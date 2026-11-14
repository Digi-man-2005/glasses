/* NimBLE central for the ring (protocol/ring.md) and the HID-over-GATT fallback.
 *
 * Decisions live in the portable core (gl_ringlink / gl_hid / gl_dev_ring_event); this file only moves
 * bytes between the radio and those functions. It is compile-checked in CI and must be proven on the
 * board (docs/bringup.md): real pairing, reconnect and notification handling cannot be tested on a host.
 *
 * Flow: poll() decides what to do -> directed connect to the bonded ring, or scan while the pairing
 * window is open -> connect -> encrypt (bond) -> discover services -> read the version -> subscribe. */
#include "ble_central.h"
#include "app.h"
#include "esp_log.h"
#include "host/ble_hs.h"
#include "host/ble_store.h"
#include "rc_proto.h"
#include <string.h>

static const char *TAG = "central";

/* Ring service UUIDs: F10D00NN-3967-461D-8691-AF2A818251BC (protocol/ring.md). BLE_UUID128_INIT is little-endian. */
#define RING_UUID(nn) BLE_UUID128_INIT(0xBC, 0x51, 0x82, 0x81, 0x2A, 0xAF, 0x91, 0x86, 0x1D, 0x46, 0x67, 0x39, (nn), 0x00, 0x0D, 0xF1)
static const ble_uuid128_t UUID_RING_SVC = RING_UUID(0x01);
static const ble_uuid128_t UUID_RING_EVENT = RING_UUID(0x02);
static const ble_uuid128_t UUID_RING_VERSION = RING_UUID(0x04);
#define UUID16_BATTERY_SVC 0x180F
#define UUID16_BATTERY_LEVEL 0x2A19
#define UUID16_HID_SVC 0x1812
#define UUID16_HID_REPORT 0x2A4D
#define UUID16_CCCD 0x2902

typedef enum { KIND_NONE, KIND_RING, KIND_HID } peer_kind_t;
typedef enum { ST_IDLE, ST_SCANNING, ST_CONNECTING, ST_SECURING, ST_DISCOVERING, ST_READY } st_t;

#define MAX_SUBS 8
typedef struct { uint16_t val_handle, end_handle; uint8_t kind; /* 0 ring event, 1 battery, 2 hid report */ } sub_t;

static struct {
    st_t st;
    uint8_t own_type;
    uint16_t conn;
    ble_addr_t peer;
    char name[17];
    peer_kind_t kind;
    bool pairing;           /* this connection is a NEW ring (window was open), not our bond */
    /* discovery */
    uint16_t svc_start[3], svc_end[3]; /* ring, battery, hid */
    uint16_t version_handle;
    sub_t subs[MAX_SUBS];
    uint8_t n_subs, sub_i;
    uint8_t svc_i;          /* which service we are enumerating characteristics of */
    uint16_t chr_end;       /* end of the range for the current characteristic discovery */
} C;

static int gap_cb(struct ble_gap_event *ev, void *arg);
static void disconnect_and_reset(void);

/* ───────── helpers ───────── */

static bool is_our_bond(const ble_addr_t *a) {
    gl_lock();
    bool r = g_dev.ring.bond.present && g_dev.ring.bond.addr_type == a->type && memcmp(g_dev.ring.bond.addr, a->val, 6) == 0;
    gl_unlock();
    return r;
}

static void reset_state(void) {
    memset(&C.svc_start, 0, sizeof C.svc_start);
    memset(&C.svc_end, 0, sizeof C.svc_end);
    C.version_handle = 0;
    C.n_subs = C.sub_i = C.svc_i = 0;
    C.kind = KIND_NONE;
    C.pairing = false;
    C.name[0] = 0;
    C.st = ST_IDLE;
    C.conn = BLE_HS_CONN_HANDLE_NONE;
}

static void disconnect_and_reset(void) {
    if (C.conn != BLE_HS_CONN_HANDLE_NONE) ble_gap_terminate(C.conn, BLE_ERR_REM_USER_CONN_TERM);
}

/* ───────── scanning (pairing window only) ───────── */

static int disc_cb(struct ble_gap_event *ev, void *arg) {
    (void)arg;
    if (ev->type == BLE_GAP_EVENT_DISC_COMPLETE) {
        if (C.st == ST_SCANNING) C.st = ST_IDLE;
        return 0;
    }
    if (ev->type != BLE_GAP_EVENT_DISC) return 0;
    const struct ble_gap_disc_desc *d = &ev->disc;
    /* only connectable advertisements */
    if (d->event_type != BLE_HCI_ADV_RPT_EVTYPE_ADV_IND && d->event_type != BLE_HCI_ADV_RPT_EVTYPE_DIR_IND) return 0;
    struct ble_hs_adv_fields f;
    if (ble_hs_adv_parse_fields(&f, d->data, d->length_data) != 0) return 0;
    bool ring = false, hid = false;
    for (int i = 0; i < f.num_uuids128; i++) if (ble_uuid_cmp(&f.uuids128[i].u, &UUID_RING_SVC.u) == 0) ring = true;
    for (int i = 0; i < f.num_uuids16; i++) if (f.uuids16[i].value == UUID16_HID_SVC) hid = true;
    if (!ring && !hid) return 0;
    /* the user decides when a new ring may bond: only inside the pairing window */
    bool open;
    gl_lock(); open = gl_dev_ring_may_bond(&g_dev, app_now_ms()); gl_unlock();
    if (!open || C.st != ST_SCANNING) return 0;
    ble_gap_disc_cancel();
    memset(C.name, 0, sizeof C.name);
    if (f.name && f.name_len) memcpy(C.name, f.name, f.name_len > 16 ? 16 : f.name_len);
    C.peer = d->addr;
    C.kind = ring ? KIND_RING : KIND_HID;
    C.pairing = true;
    C.st = ST_CONNECTING;
    int rc = ble_gap_connect(C.own_type, &d->addr, 10000, NULL, gap_cb, NULL);
    if (rc != 0) { ESP_LOGW(TAG, "connect to candidate rc=%d", rc); C.st = ST_IDLE; }
    return 0;
}

static void start_scan(void) {
    struct ble_gap_disc_params p = {.filter_duplicates = 1, .passive = 0, .itvl = 0, .window = 0, .filter_policy = 0, .limited = 0};
    int rc = ble_gap_disc(C.own_type, 15000, &p, disc_cb, NULL);
    if (rc == 0) C.st = ST_SCANNING;
    else if (rc != BLE_HS_EALREADY) ESP_LOGW(TAG, "scan rc=%d", rc);
}

/* ───────── discovery of services, characteristics, CCCDs ───────── */

static void ready(void);
static void next_service(void);

static int dsc_cb(uint16_t conn, const struct ble_gatt_error *err, uint16_t chr_val_handle, const struct ble_gatt_dsc *dsc, void *arg) {
    sub_t *s = arg;
    if (err->status == 0 && dsc && ble_uuid_u16(&dsc->uuid.u) == UUID16_CCCD) { s->end_handle = dsc->handle; return 0; }
    if (err->status == BLE_HS_EDONE || err->status != 0) {
        /* descriptors done for this characteristic: continue with the next subscription */
        (void)conn; (void)chr_val_handle;
        C.sub_i++;
        ready();
    }
    return 0;
}

static int chr_cb(uint16_t conn, const struct ble_gatt_error *err, const struct ble_gatt_chr *chr, void *arg) {
    (void)arg;
    if (err->status == 0 && chr) {
        uint16_t u16 = chr->uuid.u.type == BLE_UUID_TYPE_16 ? ble_uuid_u16(&chr->uuid.u) : 0;
        bool notify = chr->properties & (BLE_GATT_CHR_PROP_NOTIFY | BLE_GATT_CHR_PROP_INDICATE);
        if (C.svc_i == 0 && ble_uuid_cmp(&chr->uuid.u, &UUID_RING_EVENT.u) == 0 && C.n_subs < MAX_SUBS) {
            C.subs[C.n_subs++] = (sub_t){chr->val_handle, 0, 0};
        } else if (C.svc_i == 0 && ble_uuid_cmp(&chr->uuid.u, &UUID_RING_VERSION.u) == 0) {
            C.version_handle = chr->val_handle;
        } else if (C.svc_i == 1 && u16 == UUID16_BATTERY_LEVEL && notify && C.n_subs < MAX_SUBS) {
            C.subs[C.n_subs++] = (sub_t){chr->val_handle, 0, 1};
        } else if (C.svc_i == 2 && u16 == UUID16_HID_REPORT && notify && C.n_subs < MAX_SUBS) {
            C.subs[C.n_subs++] = (sub_t){chr->val_handle, 0, 2};
        }
        return 0;
    }
    (void)conn;
    if (err->status == BLE_HS_EDONE || err->status != 0) {
        C.svc_i++;
        next_service();
    }
    return 0;
}

/* enumerate characteristics of the next service we care about, then look up each CCCD */
static void next_service(void) {
    while (C.svc_i < 3 && C.svc_start[C.svc_i] == 0) C.svc_i++;
    if (C.svc_i >= 3) { C.sub_i = 0; ready(); return; }
    if (ble_gattc_disc_all_chrs(C.conn, C.svc_start[C.svc_i], C.svc_end[C.svc_i], chr_cb, NULL) != 0) disconnect_and_reset();
}

static int svc_cb(uint16_t conn, const struct ble_gatt_error *err, const struct ble_gatt_svc *svc, void *arg) {
    (void)arg; (void)conn;
    if (err->status == 0 && svc) {
        if (ble_uuid_cmp(&svc->uuid.u, &UUID_RING_SVC.u) == 0) { C.svc_start[0] = svc->start_handle; C.svc_end[0] = svc->end_handle; C.kind = KIND_RING; }
        else if (svc->uuid.u.type == BLE_UUID_TYPE_16 && ble_uuid_u16(&svc->uuid.u) == UUID16_BATTERY_SVC) { C.svc_start[1] = svc->start_handle; C.svc_end[1] = svc->end_handle; }
        else if (svc->uuid.u.type == BLE_UUID_TYPE_16 && ble_uuid_u16(&svc->uuid.u) == UUID16_HID_SVC) { C.svc_start[2] = svc->start_handle; C.svc_end[2] = svc->end_handle; if (C.kind != KIND_RING) C.kind = KIND_HID; }
        return 0;
    }
    if (err->status == BLE_HS_EDONE) {
        if (C.kind == KIND_NONE) { /* not a ring and not a HID device */
            ESP_LOGW(TAG, "peer offers neither the ring nor the HID service");
            gl_lock(); gl_dev_ring_pair_failed(&g_dev, app_now_ms(), GL_RR_INCOMPATIBLE); gl_unlock();
            disconnect_and_reset();
            return 0;
        }
        C.svc_i = 0;
        next_service();
    } else if (err->status != 0) {
        disconnect_and_reset();
    }
    return 0;
}

static int version_cb(uint16_t conn, const struct ble_gatt_error *err, struct ble_gatt_attr *attr, void *arg) {
    (void)conn; (void)arg;
    if (err->status != 0 || !attr) return 0;
    uint8_t v[2] = {0, 0};
    uint16_t n = OS_MBUF_PKTLEN(attr->om);
    if (n >= 2) os_mbuf_copydata(attr->om, 0, 2, v);
    if (!rc_version_compatible(v, n)) {
        ESP_LOGW(TAG, "ring protocol %u.%u not supported", v[0], v[1]);
        gl_lock(); gl_dev_ring_incompatible(&g_dev, app_now_ms()); gl_unlock();
        disconnect_and_reset();
    }
    return 0;
}

static int write_cb(uint16_t conn, const struct ble_gatt_error *err, struct ble_gatt_attr *attr, void *arg) {
    (void)conn; (void)attr; (void)arg;
    if (err->status != 0) ESP_LOGW(TAG, "CCCD write failed (%d)", err->status);
    C.sub_i++;
    ready();
    return 0;
}

/* subscribe to the next characteristic; when all are done the link is ready */
static void ready(void) {
    if (C.st != ST_DISCOVERING) return;
    if (C.sub_i == 0 && C.version_handle && C.kind == KIND_RING) {
        uint16_t h = C.version_handle;
        C.version_handle = 0; /* read once */
        ble_gattc_read(C.conn, h, version_cb, NULL);
    }
    while (C.sub_i < C.n_subs && C.subs[C.sub_i].end_handle == 0) {
        /* CCCD not known yet: find it among the descriptors after the value handle */
        if (ble_gattc_disc_all_dscs(C.conn, C.subs[C.sub_i].val_handle + 1, C.subs[C.sub_i].val_handle + 2, dsc_cb, &C.subs[C.sub_i]) == 0) return;
        C.sub_i++;
    }
    if (C.sub_i < C.n_subs) {
        uint8_t on[2] = {1, 0};
        if (ble_gattc_write_flat(C.conn, C.subs[C.sub_i].end_handle, on, 2, write_cb, NULL) != 0) { C.sub_i++; ready(); }
        return;
    }
    C.st = ST_READY;
    ESP_LOGI(TAG, "ring link ready (%s)", C.kind == KIND_RING ? "ring service" : "HID");
    gl_lock(); gl_dev_ring_connected(&g_dev, app_now_ms()); gl_unlock();
}

/* ───────── GAP events ───────── */

static void on_encrypted(void) {
    struct ble_gap_conn_desc d;
    if (ble_gap_conn_find(C.conn, &d) != 0) return;
    C.peer = d.peer_id_addr;
    bool ours = is_our_bond(&d.peer_id_addr);
    uint32_t now = app_now_ms();
    if (!ours) {
        /* a NEW peer finished pairing: only the glasses' pairing window may allow that */
        gl_lock();
        bool ok = gl_dev_ring_bonded(&g_dev, now, d.peer_id_addr.type, d.peer_id_addr.val, C.name);
        gl_unlock();
        if (!ok) {
            ble_store_util_delete_peer(&d.peer_id_addr);
            disconnect_and_reset();
            return;
        }
    }
    C.st = ST_DISCOVERING;
    if (ble_gattc_disc_all_svcs(C.conn, svc_cb, NULL) != 0) disconnect_and_reset();
}

static int gap_cb(struct ble_gap_event *ev, void *arg) {
    (void)arg;
    switch (ev->type) {
    case BLE_GAP_EVENT_CONNECT:
        if (ev->connect.status != 0) {
            ESP_LOGW(TAG, "connect failed (%d)", ev->connect.status);
            if (C.pairing) { gl_lock(); gl_dev_ring_pair_failed(&g_dev, app_now_ms(), GL_RR_TIMEOUT); gl_unlock(); }
            reset_state();
            return 0;
        }
        C.conn = ev->connect.conn_handle;
        C.st = ST_SECURING;
        {
            struct ble_gap_conn_desc d;
            if (ble_gap_conn_find(C.conn, &d) == 0) C.peer = d.peer_id_addr;
        }
        if (ble_gap_security_initiate(C.conn) != 0) disconnect_and_reset(); /* bonds (new peer) or re-encrypts (bonded) */
        return 0;
    case BLE_GAP_EVENT_ENC_CHANGE:
        if (ev->enc_change.conn_handle != C.conn) return 0;
        if (ev->enc_change.status != 0) {
            ESP_LOGW(TAG, "encryption/pairing failed (%d)", ev->enc_change.status);
            gl_lock();
            if (C.pairing) gl_dev_ring_pair_failed(&g_dev, app_now_ms(), GL_RR_AUTH_FAILED);
            else gl_dev_ring_pair_failed(&g_dev, app_now_ms(), GL_RR_BOND_LOST); /* the bonded ring no longer accepts our keys */
            gl_unlock();
            disconnect_and_reset();
            return 0;
        }
        on_encrypted();
        return 0;
    case BLE_GAP_EVENT_DISCONNECT:
        if (ev->disconnect.conn.conn_handle != C.conn) return 0;
        ESP_LOGI(TAG, "ring disconnected (reason %d)", ev->disconnect.reason);
        gl_lock(); gl_dev_ring_disconnected(&g_dev, app_now_ms()); gl_unlock();
        reset_state(); /* poll() reconnects with a backoff */
        return 0;
    case BLE_GAP_EVENT_REPEAT_PAIRING: {
        /* The peer claims to have lost its bond. Re-pair only inside the pairing window; never silently replace. */
        bool open;
        gl_lock(); open = gl_dev_ring_may_bond(&g_dev, app_now_ms()); gl_unlock();
        if (!open) return BLE_GAP_REPEAT_PAIRING_IGNORE;
        struct ble_gap_conn_desc d;
        if (ble_gap_conn_find(ev->repeat_pairing.conn_handle, &d) == 0) ble_store_util_delete_peer(&d.peer_id_addr);
        return BLE_GAP_REPEAT_PAIRING_RETRY;
    }
    case BLE_GAP_EVENT_NOTIFY_RX: {
        if (ev->notify_rx.conn_handle != C.conn || C.st != ST_READY) return 0;
        uint8_t buf[32];
        uint16_t n = OS_MBUF_PKTLEN(ev->notify_rx.om);
        if (n > sizeof buf) n = sizeof buf;
        os_mbuf_copydata(ev->notify_rx.om, 0, n, buf);
        uint32_t now = app_now_ms();
        for (int i = 0; i < C.n_subs; i++) {
            if (C.subs[i].val_handle != ev->notify_rx.attr_handle) continue;
            gl_lock();
            if (C.subs[i].kind == 0) {
                rc_event_t e;
                if (rc_event_decode(buf, n, &e)) {
                    ESP_LOGI(TAG, "ring event kind=%u seq=%u%s", e.kind, e.seq, g_dev.host_owned ? " (hosted: forwarded)" : " (standalone: acts)");
                    gl_dev_ring_event(&g_dev, now, &e);
                }
            } else if (C.subs[i].kind == 1) {
                if (n >= 1) gl_dev_ring_battery(&g_dev, buf[0]);
            } else {
                ESP_LOGI(TAG, "hid report len=%u", (unsigned)n);
                gl_dev_hid_report(&g_dev, now, buf, n);
            }
            gl_unlock();
        }
        return 0;
    }
    default: return 0;
    }
}

/* ───────── public ───────── */

void ble_central_start(void) {
    ble_hs_id_infer_auto(1, &C.own_type); /* private (resolvable) own address, enabled in on_sync (ble_ring.c) */
    reset_state();
}

void ble_central_poll(void) {
    static uint32_t next_try;
    uint32_t now = app_now_ms();
    bool forget = false, open = false, have_bond = false;
    ble_addr_t bond;
    gl_lock();
    forget = g_dev.ring.forget_pending;
    open = gl_dev_ring_may_bond(&g_dev, now);
    have_bond = g_dev.ring.bond.present;
    bond.type = g_dev.ring.bond.addr_type;
    memcpy(bond.val, g_dev.ring.bond.addr, 6);
    gl_unlock();

    if (forget) { /* delete the keys of the forgotten ring, drop the link */
        if (C.conn != BLE_HS_CONN_HANDLE_NONE) disconnect_and_reset();
        ble_store_clear();
        gl_lock(); gl_ringlink_forget_done(&g_dev.ring); gl_unlock();
        return;
    }
    if (C.st == ST_SCANNING && !open) { ble_gap_disc_cancel(); C.st = ST_IDLE; }
    if (C.st != ST_IDLE) return;
    if ((int32_t)(now - next_try) < 0) return;

    if (open) { /* a new ring may bond: look for one */
        start_scan();
        next_try = now + 1000;
    } else if (have_bond) { /* reconnect to the bonded ring, with a 2 s backoff between attempts */
        C.peer = bond;
        C.pairing = false;
        C.st = ST_CONNECTING;
        gl_lock(); gl_dev_ring_connecting(&g_dev, now); gl_unlock();
        int rc = ble_gap_connect(C.own_type, &bond, 5000, NULL, gap_cb, NULL);
        if (rc != 0) C.st = ST_IDLE;
        next_try = now + 2000;
    }
}
