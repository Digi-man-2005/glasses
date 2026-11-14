/* BLE peripheral of the stand-in ring: the ring service (protocol/ring.md), battery, device information,
 * and a standard HID-over-GATT consumer-control profile. Pairing: LE Secure Connections, bonded, Just Works,
 * advertising as pairable only in pairing mode (60 s) or to the bonded central. */
#include "ring_ble.h"
#include <string.h>
#include "esp_log.h"
#include "esp_timer.h"
#include "host/ble_hs.h"
#include "host/ble_store.h"
#include "host/util/util.h"
#include "nimble/nimble_port.h"
#include "nimble/nimble_port_freertos.h"
#include "rc_app.h"
#include "services/gap/ble_svc_gap.h"
#include "services/gatt/ble_svc_gatt.h"
#include "sdkconfig.h"

void ble_store_config_init(void);
static const char *TAG = "ring-ble";

#define RING_UUID(nn) BLE_UUID128_INIT(0xBC, 0x51, 0x82, 0x81, 0x2A, 0xAF, 0x91, 0x86, 0x1D, 0x46, 0x67, 0x39, (nn), 0x00, 0x0D, 0xF1)
static const ble_uuid128_t u_svc = RING_UUID(0x01), u_event = RING_UUID(0x02), u_config = RING_UUID(0x03), u_version = RING_UUID(0x04), u_control = RING_UUID(0x05);

static uint8_t s_own_type;
static uint16_t s_conn = BLE_HS_CONN_HANDLE_NONE;
static uint16_t s_event_h, s_battery_h, s_report_h;
static bool s_sub_event, s_sub_battery, s_sub_report;
static uint8_t s_battery = 100;
static rc_config_t s_cfg;
static ring_ctl_cb s_ctl_cb;
static void (*s_cfg_cb)(const rc_config_t *);
static volatile int64_t s_pairing_until_us;
static volatile bool s_encrypted;

void ring_ble_set_control_cb(ring_ctl_cb cb) { s_ctl_cb = cb; }
void ring_ble_set_config_cb(void (*cb)(const rc_config_t *)) { s_cfg_cb = cb; }
void ring_ble_set_initial_config(const rc_config_t *c) { s_cfg = *c; }
bool ring_ble_connected(void) { return s_conn != BLE_HS_CONN_HANDLE_NONE; }

/* Every access needs an ENCRYPTED and BONDED link (see the glasses firmware's ble_ring.c for why not AUTHEN). */
static bool link_ok(uint16_t conn) {
    struct ble_gap_conn_desc d;
    return ble_gap_conn_find(conn, &d) == 0 && d.sec_state.encrypted && d.sec_state.bonded;
}

static bool pairing_active(void) { return esp_timer_get_time() < s_pairing_until_us; }

bool ring_ble_bonded(void) {
    int n = 0;
    return ble_store_util_count(BLE_STORE_OBJ_TYPE_PEER_SEC, &n) == 0 && n > 0;
}

static void advertise(void);

/* ───────── GATT ───────── */

static int version_access(uint16_t ch, uint16_t ah, struct ble_gatt_access_ctxt *c, void *arg) {
    (void)ah; (void)arg;
    if (!link_ok(ch)) return BLE_ATT_ERR_INSUFFICIENT_ENC;
    uint8_t v[2] = {RC_PROTO_MAJOR, RC_PROTO_MINOR};
    return os_mbuf_append(c->om, v, 2) == 0 ? 0 : BLE_ATT_ERR_INSUFFICIENT_RES;
}

static int config_access(uint16_t ch, uint16_t ah, struct ble_gatt_access_ctxt *c, void *arg) {
    (void)ah; (void)arg;
    if (!link_ok(ch)) return BLE_ATT_ERR_INSUFFICIENT_ENC;
    if (c->op == BLE_GATT_ACCESS_OP_READ_CHR) {
        uint8_t b[RC_CONFIG_LEN];
        rc_config_encode(&s_cfg, b);
        return os_mbuf_append(c->om, b, sizeof b) == 0 ? 0 : BLE_ATT_ERR_INSUFFICIENT_RES;
    }
    uint8_t b[RC_CONFIG_LEN + 1];
    uint16_t n = OS_MBUF_PKTLEN(c->om);
    if (n != RC_CONFIG_LEN) return BLE_ATT_ERR_INVALID_ATTR_VALUE_LEN;
    os_mbuf_copydata(c->om, 0, n, b);
    rc_config_t t;
    if (!rc_config_decode(b, n, &t)) return BLE_ATT_ERR_INVALID_PDU; /* out of range: rejected, nothing changes */
    s_cfg = t;
    if (s_cfg_cb) s_cfg_cb(&t);
    return 0;
}

static int control_access(uint16_t ch, uint16_t ah, struct ble_gatt_access_ctxt *c, void *arg) {
    (void)ah; (void)arg;
    if (!link_ok(ch)) return BLE_ATT_ERR_INSUFFICIENT_ENC;
#if CONFIG_RING_TEST_MODE
    uint8_t b[2] = {0, 0};
    uint16_t n = OS_MBUF_PKTLEN(c->om);
    if (n < 1 || n > 2) return BLE_ATT_ERR_INVALID_ATTR_VALUE_LEN;
    os_mbuf_copydata(c->om, 0, n, b);
    if (b[0] == 2) { /* set the reported battery level and notify it */
        s_battery = b[1] > 100 ? 100 : b[1];
        if (s_sub_battery && s_conn != BLE_HS_CONN_HANDLE_NONE) ble_gatts_notify_custom(s_conn, s_battery_h, ble_hs_mbuf_from_flat(&s_battery, 1));
    } else if (s_ctl_cb) {
        s_ctl_cb(b[0], b[1]);
    }
    return 0;
#else
    (void)c;
    return BLE_ATT_ERR_WRITE_NOT_PERMITTED;
#endif
}

static int battery_access(uint16_t ch, uint16_t ah, struct ble_gatt_access_ctxt *c, void *arg) {
    (void)ah; (void)arg;
    if (!link_ok(ch)) return BLE_ATT_ERR_INSUFFICIENT_ENC;
    return os_mbuf_append(c->om, &s_battery, 1) == 0 ? 0 : BLE_ATT_ERR_INSUFFICIENT_RES;
}

static int dis_access(uint16_t ch, uint16_t ah, struct ble_gatt_access_ctxt *c, void *arg) {
    (void)ch; (void)ah; (void)arg;
    static const char fw[] = "ring-standin-0.1.0";
    return os_mbuf_append(c->om, fw, sizeof fw - 1) == 0 ? 0 : BLE_ATT_ERR_INSUFFICIENT_RES;
}

/* HID: consumer control, one 16-bit usage, report id 1 */
static const uint8_t hid_report_map[] = {
    0x05, 0x0C, 0x09, 0x01, 0xA1, 0x01, 0x85, 0x01, 0x15, 0x00, 0x26, 0xFF, 0x03, 0x19, 0x00, 0x2A, 0xFF, 0x03, 0x75, 0x10, 0x95, 0x01, 0x81, 0x00, 0xC0};
static int hid_access(uint16_t ch, uint16_t ah, struct ble_gatt_access_ctxt *c, void *arg) {
    (void)ah;
    if (!link_ok(ch)) return BLE_ATT_ERR_INSUFFICIENT_ENC;
    switch ((uintptr_t)arg) {
    case 0x2A4A: { static const uint8_t info[4] = {0x11, 0x01, 0x00, 0x02}; /* HID 1.11, no country, normally connectable */ return os_mbuf_append(c->om, info, 4) == 0 ? 0 : BLE_ATT_ERR_INSUFFICIENT_RES; }
    case 0x2A4B: return os_mbuf_append(c->om, hid_report_map, sizeof hid_report_map) == 0 ? 0 : BLE_ATT_ERR_INSUFFICIENT_RES;
    case 0x2A4D: { uint8_t v[2] = {0, 0}; return os_mbuf_append(c->om, v, 2) == 0 ? 0 : BLE_ATT_ERR_INSUFFICIENT_RES; }
    case 0x2A4C: return 0; /* control point (suspend / exit suspend): nothing to do */
    case 0x2A4E: { uint8_t m = 1; /* report protocol */ return c->op == BLE_GATT_ACCESS_OP_READ_CHR ? (os_mbuf_append(c->om, &m, 1) == 0 ? 0 : BLE_ATT_ERR_INSUFFICIENT_RES) : 0; }
    default: return BLE_ATT_ERR_UNLIKELY;
    }
}
static int report_ref_access(uint16_t ch, uint16_t ah, struct ble_gatt_access_ctxt *c, void *arg) {
    (void)ch; (void)ah; (void)arg;
    static const uint8_t ref[2] = {1, 1}; /* report id 1, input */
    return os_mbuf_append(c->om, ref, 2) == 0 ? 0 : BLE_ATT_ERR_INSUFFICIENT_RES;
}

#define ENC_R (BLE_GATT_CHR_F_READ | BLE_GATT_CHR_F_READ_ENC)
static const struct ble_gatt_svc_def svcs[] = {
    {.type = BLE_GATT_SVC_TYPE_PRIMARY, .uuid = &u_svc.u,
     .characteristics = (struct ble_gatt_chr_def[]){
         {.uuid = &u_event.u, .access_cb = battery_access /* unused: notify-only */, .val_handle = &s_event_h, .flags = BLE_GATT_CHR_F_NOTIFY | BLE_GATT_CHR_F_READ_ENC | BLE_GATT_CHR_F_READ},
         {.uuid = &u_config.u, .access_cb = config_access, .flags = ENC_R | BLE_GATT_CHR_F_WRITE | BLE_GATT_CHR_F_WRITE_ENC},
         {.uuid = &u_version.u, .access_cb = version_access, .flags = ENC_R},
         {.uuid = &u_control.u, .access_cb = control_access, .flags = BLE_GATT_CHR_F_WRITE | BLE_GATT_CHR_F_WRITE_ENC},
         {0}}},
    {.type = BLE_GATT_SVC_TYPE_PRIMARY, .uuid = BLE_UUID16_DECLARE(0x180F),
     .characteristics = (struct ble_gatt_chr_def[]){
         {.uuid = BLE_UUID16_DECLARE(0x2A19), .access_cb = battery_access, .val_handle = &s_battery_h, .flags = ENC_R | BLE_GATT_CHR_F_NOTIFY},
         {0}}},
    {.type = BLE_GATT_SVC_TYPE_PRIMARY, .uuid = BLE_UUID16_DECLARE(0x180A),
     .characteristics = (struct ble_gatt_chr_def[]){
         {.uuid = BLE_UUID16_DECLARE(0x2A26), .access_cb = dis_access, .flags = BLE_GATT_CHR_F_READ},
         {0}}},
    {.type = BLE_GATT_SVC_TYPE_PRIMARY, .uuid = BLE_UUID16_DECLARE(0x1812),
     .characteristics = (struct ble_gatt_chr_def[]){
         {.uuid = BLE_UUID16_DECLARE(0x2A4A), .access_cb = hid_access, .arg = (void *)0x2A4A, .flags = ENC_R},
         {.uuid = BLE_UUID16_DECLARE(0x2A4B), .access_cb = hid_access, .arg = (void *)0x2A4B, .flags = ENC_R},
         {.uuid = BLE_UUID16_DECLARE(0x2A4C), .access_cb = hid_access, .arg = (void *)0x2A4C, .flags = BLE_GATT_CHR_F_WRITE_NO_RSP},
         {.uuid = BLE_UUID16_DECLARE(0x2A4E), .access_cb = hid_access, .arg = (void *)0x2A4E, .flags = BLE_GATT_CHR_F_READ | BLE_GATT_CHR_F_WRITE_NO_RSP},
         {.uuid = BLE_UUID16_DECLARE(0x2A4D), .access_cb = hid_access, .arg = (void *)0x2A4D, .val_handle = &s_report_h, .flags = ENC_R | BLE_GATT_CHR_F_NOTIFY,
          .descriptors = (struct ble_gatt_dsc_def[]){{.uuid = BLE_UUID16_DECLARE(0x2908), .att_flags = BLE_ATT_F_READ, .access_cb = report_ref_access}, {0}}},
         {0}}},
    {0}};

/* ───────── sending ───────── */

static void send_report(uint16_t usage) {
    uint8_t v[2] = {(uint8_t)usage, (uint8_t)(usage >> 8)};
    ble_gatts_notify_custom(s_conn, s_report_h, ble_hs_mbuf_from_flat(v, 2));
}

void ring_ble_send(const rc_event_t *ev) {
    if (s_conn == BLE_HS_CONN_HANDLE_NONE || !s_encrypted || !link_ok(s_conn)) return; /* events only go over an encrypted, bonded link */
    if (s_sub_event) {
        uint8_t b[RC_EVENT_LEN];
        rc_event_encode(ev, b);
        ble_gatts_notify_custom(s_conn, s_event_h, ble_hs_mbuf_from_flat(b, sizeof b));
    }
    uint16_t usage;
    if (s_sub_report && rc_hid_usage((rc_ev_t)ev->kind, &usage)) { /* media-key press and release */
        send_report(usage);
        vTaskDelay(pdMS_TO_TICKS(30));
        send_report(0);
    }
}

/* ───────── GAP ───────── */

static int gap_event(struct ble_gap_event *ev, void *arg) {
    (void)arg;
    switch (ev->type) {
    case BLE_GAP_EVENT_CONNECT:
        if (ev->connect.status == 0) {
            s_conn = ev->connect.conn_handle;
            s_encrypted = false;
            s_sub_event = s_sub_battery = s_sub_report = false;
        } else {
            advertise();
        }
        break;
    case BLE_GAP_EVENT_ENC_CHANGE:
        s_encrypted = ev->enc_change.status == 0;
        if (s_encrypted && ring_ble_bonded()) s_pairing_until_us = 0; /* bonded: the pairing mode is over */
        ESP_LOGI(TAG, "encryption %s", s_encrypted ? "on" : "FAILED");
        if (!s_encrypted) ble_gap_terminate(ev->enc_change.conn_handle, BLE_ERR_REM_USER_CONN_TERM);
        break;
    case BLE_GAP_EVENT_SUBSCRIBE:
        if (!link_ok(ev->subscribe.conn_handle)) break; /* an unbonded link cannot subscribe to anything */
        if (ev->subscribe.attr_handle == s_event_h) s_sub_event = ev->subscribe.cur_notify;
        if (ev->subscribe.attr_handle == s_battery_h) s_sub_battery = ev->subscribe.cur_notify;
        if (ev->subscribe.attr_handle == s_report_h) s_sub_report = ev->subscribe.cur_notify;
        break;
    case BLE_GAP_EVENT_DISCONNECT:
        s_conn = BLE_HS_CONN_HANDLE_NONE;
        s_encrypted = false;
        advertise();
        break;
    case BLE_GAP_EVENT_ADV_COMPLETE:
        advertise();
        break;
    case BLE_GAP_EVENT_REPEAT_PAIRING: { /* the central lost its bond: only replace ours in pairing mode */
        if (!pairing_active()) return BLE_GAP_REPEAT_PAIRING_IGNORE;
        struct ble_gap_conn_desc d;
        ble_gap_conn_find(ev->repeat_pairing.conn_handle, &d);
        ble_store_util_delete_peer(&d.peer_id_addr);
        return BLE_GAP_REPEAT_PAIRING_RETRY;
    }
    default: break;
    }
    return 0;
}

/* Advertise only when allowed: to the bonded central (accept list), or to anyone during the pairing mode.
 * An unbonded ring outside pairing mode stays silent. */
static void advertise(void) {
    if (s_conn != BLE_HS_CONN_HANDLE_NONE) return;
    bool bonded = ring_ble_bonded();
    bool pairing = pairing_active();
    ble_gap_adv_stop();
    if (!bonded && !pairing) return;
    struct ble_hs_adv_fields f;
    memset(&f, 0, sizeof f);
    f.flags = BLE_HS_ADV_F_DISC_GEN | BLE_HS_ADV_F_BREDR_UNSUP;
    f.uuids128 = (ble_uuid128_t *)&u_svc;
    f.num_uuids128 = 1;
    f.uuids128_is_complete = 0;
    static ble_uuid16_t hid = BLE_UUID16_INIT(0x1812);
    f.uuids16 = &hid;
    f.num_uuids16 = 1;
    f.uuids16_is_complete = 1;
    f.appearance = 0x03C0; /* generic HID */
    f.appearance_is_present = 1;
    if (ble_gap_adv_set_fields(&f) != 0) return;
    struct ble_hs_adv_fields rsp;
    memset(&rsp, 0, sizeof rsp);
    const char *name = ble_svc_gap_device_name();
    rsp.name = (uint8_t *)name;
    rsp.name_len = (uint8_t)strlen(name);
    rsp.name_is_complete = 1;
    ble_gap_adv_rsp_set_fields(&rsp);
    struct ble_gap_adv_params p;
    memset(&p, 0, sizeof p);
    p.conn_mode = BLE_GAP_CONN_MODE_UND;
    p.disc_mode = BLE_GAP_DISC_MODE_GEN;
    if (bonded && !pairing) {
        /* only the bonded central may connect: accept list from the stored bond */
        ble_addr_t peers[4];
        int n = 0;
        if (ble_store_util_bonded_peers(peers, &n, 4) == 0 && n > 0) {
            ble_gap_wl_set(peers, (uint8_t)n);
            p.filter_policy = BLE_HCI_ADV_FILT_CONN;
        }
    }
    int rc = ble_gap_adv_start(s_own_type, NULL, BLE_HS_FOREVER, &p, gap_event, NULL);
    if (rc != 0 && rc != BLE_HS_EALREADY) ESP_LOGW(TAG, "adv rc=%d", rc);
}

void ring_ble_pairing_mode(void) {
    s_pairing_until_us = esp_timer_get_time() + 60LL * 1000000;
    if (s_conn == BLE_HS_CONN_HANDLE_NONE) advertise();
}

void ring_ble_forget(void) {
    ble_store_clear();
    s_pairing_until_us = 0;
    ble_gap_adv_stop();
}

static void on_sync(void) {
    ble_hs_id_infer_auto(1, &s_own_type);
    advertise();
}

static void host_task(void *p) {
    (void)p;
    nimble_port_run();
    nimble_port_freertos_deinit();
}

esp_err_t ring_ble_init(void) {
    esp_err_t e = nimble_port_init();
    if (e != ESP_OK) return e;
    ble_hs_cfg.sync_cb = on_sync;
    ble_hs_cfg.sm_bonding = 1;
    ble_hs_cfg.sm_sc = 1;
    ble_hs_cfg.sm_mitm = 0;
    ble_hs_cfg.sm_our_key_dist = BLE_SM_PAIR_KEY_DIST_ENC | BLE_SM_PAIR_KEY_DIST_ID;
    ble_hs_cfg.sm_their_key_dist = BLE_SM_PAIR_KEY_DIST_ENC | BLE_SM_PAIR_KEY_DIST_ID;
    ble_svc_gap_init();
    ble_svc_gatt_init();
    if (ble_gatts_count_cfg(svcs) != 0 || ble_gatts_add_svcs(svcs) != 0) return ESP_FAIL;
    ble_svc_gap_device_name_set("Ring");
    ble_store_config_init();
    nimble_port_freertos_init(host_task);
    return ESP_OK;
}
