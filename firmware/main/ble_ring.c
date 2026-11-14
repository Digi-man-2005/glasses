/* BLE peripheral: the phone-facing settings service. (The ring itself is handled by ble_central.c: the
 * glasses are the BLE central and connect to the ring.)
 *
 * Settings service F10D0101-3967-461D-8691-AF2A818251BC (project-generated UUIDs; see protocol/spec.md §9):
 *  - mode, dimming, brightness, video_format: read always; write only in STANDALONE (ownership rule, spec §5)
 *  - ring_state (read): GET_RING body; ring_pair (write 1/0): open/close the 60 s pairing window;
 *    ring_forget (write any): forget the bonded ring; ring_map (write kind,action); hid_learn (write target|255)
 * Every write needs an encrypted (bonded) link. */
#include "ble_ring.h"
#include "app.h"
#include "ble_central.h"
#include "esp_log.h"
#include "host/ble_hs.h"
#include "host/util/util.h"
#include "nimble/nimble_port.h"
#include "nimble/nimble_port_freertos.h"
#include "services/gap/ble_svc_gap.h"
#include "services/gatt/ble_svc_gatt.h"
#include "nvs_flash.h"
#include <string.h>

void ble_store_config_init(void);

static const char *TAG = "ble";
static uint8_t s_own_addr_type;

#define SETTINGS_UUID(nn) BLE_UUID128_INIT(0xBC, 0x51, 0x82, 0x81, 0x2A, 0xAF, 0x91, 0x86, 0x1D, 0x46, 0x67, 0x39, (nn), 0x01, 0x0D, 0xF1)
static const ble_uuid128_t svc_settings = SETTINGS_UUID(0x01);
static const ble_uuid128_t chr_mode = SETTINGS_UUID(0x03);
static const ble_uuid128_t chr_dim = SETTINGS_UUID(0x04);
static const ble_uuid128_t chr_bri = SETTINGS_UUID(0x05);
static const ble_uuid128_t chr_vf = SETTINGS_UUID(0x06);
static const ble_uuid128_t chr_ring_state = SETTINGS_UUID(0x07);
static const ble_uuid128_t chr_ring_pair = SETTINGS_UUID(0x08);
static const ble_uuid128_t chr_ring_forget = SETTINGS_UUID(0x09);
static const ble_uuid128_t chr_ring_map = SETTINGS_UUID(0x0A);
static const ble_uuid128_t chr_hid_learn = SETTINGS_UUID(0x0B);

#define ATT_ERR_HOST_OWNS 0x80

/* Every access needs an ENCRYPTED and BONDED link (LE Secure Connections, Just Works + bond): a connection that merely
 * connected, or paired without bonding, can read and write nothing. (Just Works is unauthenticated, so the flag
 * BLE_GATT_CHR_F_*_AUTHEN would refuse everyone: the bond + the pairing window are the access control.) */
static bool link_ok(uint16_t conn) {
    struct ble_gap_conn_desc d;
    return ble_gap_conn_find(conn, &d) == 0 && d.sec_state.encrypted && d.sec_state.bonded;
}

/* arg = which message to use for the write (GL_MSG_SET_*), value size 1 or 2 bytes */
static int setting_access(uint16_t ch, uint16_t ah, struct ble_gatt_access_ctxt *ctxt, void *arg) {
    (void)ah;
    if (!link_ok(ch)) return BLE_ATT_ERR_INSUFFICIENT_ENC;
    uint16_t msg = (uint16_t)(uintptr_t)arg;
    if (ctxt->op == BLE_GATT_ACCESS_OP_READ_CHR) {
        gl_lock();
        uint16_t v = msg == GL_MSG_SET_MODE ? g_dev.mode : msg == GL_MSG_SET_DIMMING ? g_dev.dimming : msg == GL_MSG_SET_BRIGHTNESS ? gl_dev_applied_brightness(&g_dev) : g_dev.video_setting;
        gl_unlock();
        uint8_t b[2] = {(uint8_t)v, (uint8_t)(v >> 8)};
        size_t n = (msg == GL_MSG_SET_DIMMING || msg == GL_MSG_SET_BRIGHTNESS) ? 2 : 1;
        return os_mbuf_append(ctxt->om, b, n) == 0 ? 0 : BLE_ATT_ERR_INSUFFICIENT_RES;
    }
    if (ctxt->op != BLE_GATT_ACCESS_OP_WRITE_CHR) return BLE_ATT_ERR_UNLIKELY;
    uint8_t buf[2];
    uint16_t len = OS_MBUF_PKTLEN(ctxt->om);
    if (len == 0 || len > 2) return BLE_ATT_ERR_INVALID_ATTR_VALUE_LEN;
    os_mbuf_copydata(ctxt->om, 0, len, buf);
    gl_lock();
    int rc = 0;
    if (g_dev.host_owned) {
        rc = ATT_ERR_HOST_OWNS; /* host owns control while hosted */
    } else {
        gl_frame_t f = {GL_KIND_REQUEST, msg, 0, len, buf};
        uint8_t resp[8];
        size_t rn;
        gl_dev_handle(&g_dev, app_now_ms(), &f, resp, &rn);
        rc = resp[0] == GL_ST_OK ? 0 : (resp[0] == GL_ST_BAD_LENGTH ? BLE_ATT_ERR_INVALID_ATTR_VALUE_LEN : BLE_ATT_ERR_UNLIKELY);
    }
    gl_unlock();
    return rc;
}

/* ring link controls: they go through the same request handler the USB host uses */
static int ring_access(uint16_t ch, uint16_t ah, struct ble_gatt_access_ctxt *ctxt, void *arg) {
    (void)ah;
    if (!link_ok(ch)) return BLE_ATT_ERR_INSUFFICIENT_ENC;
    uint16_t msg = (uint16_t)(uintptr_t)arg;
    if (ctxt->op == BLE_GATT_ACCESS_OP_READ_CHR) {
        uint8_t resp[GL_MAX_PAYLOAD];
        size_t rn = 0;
        gl_lock();
        gl_frame_t f = {GL_KIND_REQUEST, GL_MSG_GET_RING, 0, 0, NULL};
        gl_dev_handle(&g_dev, app_now_ms(), &f, resp, &rn);
        gl_unlock();
        return os_mbuf_append(ctxt->om, resp + 1, rn - 1) == 0 ? 0 : BLE_ATT_ERR_INSUFFICIENT_RES;
    }
    if (ctxt->op != BLE_GATT_ACCESS_OP_WRITE_CHR) return BLE_ATT_ERR_UNLIKELY;
    uint8_t buf[2] = {0, 0};
    uint16_t len = OS_MBUF_PKTLEN(ctxt->om);
    if (len > 2) return BLE_ATT_ERR_INVALID_ATTR_VALUE_LEN;
    if (len) os_mbuf_copydata(ctxt->om, 0, len, buf);
    uint8_t resp[8];
    size_t rn;
    gl_frame_t f = {GL_KIND_REQUEST, msg, 0, msg == GL_MSG_RING_FORGET ? 0 : len, buf};
    gl_lock();
    gl_dev_handle(&g_dev, app_now_ms(), &f, resp, &rn);
    gl_unlock();
    return resp[0] == GL_ST_OK ? 0 : (resp[0] == GL_ST_BAD_LENGTH ? BLE_ATT_ERR_INVALID_ATTR_VALUE_LEN : BLE_ATT_ERR_UNLIKELY);
}

#define RW (BLE_GATT_CHR_F_READ | BLE_GATT_CHR_F_READ_ENC | BLE_GATT_CHR_F_WRITE | BLE_GATT_CHR_F_WRITE_ENC)
#define WO (BLE_GATT_CHR_F_WRITE | BLE_GATT_CHR_F_WRITE_ENC)
static const struct ble_gatt_svc_def gatt_svcs[] = {
    {.type = BLE_GATT_SVC_TYPE_PRIMARY,
     .uuid = &svc_settings.u,
     .characteristics = (struct ble_gatt_chr_def[]){
         {.uuid = &chr_mode.u, .access_cb = setting_access, .arg = (void *)(uintptr_t)GL_MSG_SET_MODE, .flags = RW},
         {.uuid = &chr_dim.u, .access_cb = setting_access, .arg = (void *)(uintptr_t)GL_MSG_SET_DIMMING, .flags = RW},
         {.uuid = &chr_bri.u, .access_cb = setting_access, .arg = (void *)(uintptr_t)GL_MSG_SET_BRIGHTNESS, .flags = RW},
         {.uuid = &chr_vf.u, .access_cb = setting_access, .arg = (void *)(uintptr_t)GL_MSG_SET_VIDEO_FORMAT, .flags = RW},
         {.uuid = &chr_ring_state.u, .access_cb = ring_access, .arg = (void *)(uintptr_t)GL_MSG_GET_RING, .flags = BLE_GATT_CHR_F_READ | BLE_GATT_CHR_F_READ_ENC},
         {.uuid = &chr_ring_pair.u, .access_cb = ring_access, .arg = (void *)(uintptr_t)GL_MSG_RING_PAIRING, .flags = WO},
         {.uuid = &chr_ring_forget.u, .access_cb = ring_access, .arg = (void *)(uintptr_t)GL_MSG_RING_FORGET, .flags = WO},
         {.uuid = &chr_ring_map.u, .access_cb = ring_access, .arg = (void *)(uintptr_t)GL_MSG_SET_RING_MAPPING, .flags = WO},
         {.uuid = &chr_hid_learn.u, .access_cb = ring_access, .arg = (void *)(uintptr_t)GL_MSG_RING_LEARN, .flags = WO},
         {0}}},
    {0}};

static void advertise(void);

/* phone connections only: the ring is handled by ble_central.c */
static int gap_event(struct ble_gap_event *ev, void *arg) {
    (void)arg;
    switch (ev->type) {
    case BLE_GAP_EVENT_CONNECT:
        ESP_LOGI(TAG, "phone connect status=%d", ev->connect.status);
        if (ev->connect.status == 0) {
            struct ble_gap_conn_desc d;
            if (ble_gap_conn_find(ev->connect.conn_handle, &d) == 0 && !d.sec_state.encrypted) ble_gap_security_initiate(ev->connect.conn_handle);
        } else {
            advertise();
        }
        break;
    case BLE_GAP_EVENT_DISCONNECT:
    case BLE_GAP_EVENT_ADV_COMPLETE:
        advertise();
        break;
    case BLE_GAP_EVENT_REPEAT_PAIRING: { /* the phone lost its bond: replace ours */
        struct ble_gap_conn_desc d;
        ble_gap_conn_find(ev->repeat_pairing.conn_handle, &d);
        ble_store_util_delete_peer(&d.peer_id_addr);
        return BLE_GAP_REPEAT_PAIRING_RETRY;
    }
    default: break;
    }
    return 0;
}

static void advertise(void) {
    struct ble_hs_adv_fields f;
    memset(&f, 0, sizeof f);
    const char *name = ble_svc_gap_device_name();
    f.flags = BLE_HS_ADV_F_DISC_GEN | BLE_HS_ADV_F_BREDR_UNSUP;
    f.name = (uint8_t *)name;
    f.name_len = (uint8_t)strlen(name);
    f.name_is_complete = 1;
    if (ble_gap_adv_set_fields(&f) != 0) return;
    struct ble_gap_adv_params p;
    memset(&p, 0, sizeof p);
    p.conn_mode = BLE_GAP_CONN_MODE_UND;
    p.disc_mode = BLE_GAP_DISC_MODE_GEN;
    int rc = ble_gap_adv_start(s_own_addr_type, NULL, BLE_HS_FOREVER, &p, gap_event, NULL);
    if (rc != 0 && rc != BLE_HS_EALREADY) ESP_LOGW(TAG, "adv start rc=%d", rc);
}

/* ble_central_poll runs inside the NimBLE host task (its state is not shared with other tasks) */
static struct ble_npl_callout s_poll;
static void poll_cb(struct ble_npl_event *ev) {
    (void)ev;
    ble_central_poll();
    ble_npl_callout_reset(&s_poll, ble_npl_time_ms_to_ticks32(200));
}

static void on_sync(void) {
    /* privacy=1: resolvable private own address (S3/C3 use controller-based privacy; the bonded IRK goes into the resolving list) */
    ble_hs_id_infer_auto(1, &s_own_addr_type);
    advertise();
    ble_central_start();
    ble_npl_callout_init(&s_poll, nimble_port_get_dflt_eventq(), poll_cb, NULL);
    ble_npl_callout_reset(&s_poll, ble_npl_time_ms_to_ticks32(200));
}

static void host_task(void *p) {
    (void)p;
    nimble_port_run();
    nimble_port_freertos_deinit();
}

esp_err_t ble_ring_init(void) {
    esp_err_t e = nimble_port_init();
    if (e != ESP_OK) return e;
    ble_hs_cfg.sync_cb = on_sync;
    ble_hs_cfg.sm_bonding = 1;
    ble_hs_cfg.sm_sc = 1;   /* LE Secure Connections; legacy pairing is compiled out (sdkconfig.defaults) */
    ble_hs_cfg.sm_mitm = 0; /* the ring has no display: Just Works, bonded, only inside the pairing window */
    ble_hs_cfg.sm_our_key_dist = BLE_SM_PAIR_KEY_DIST_ENC | BLE_SM_PAIR_KEY_DIST_ID;
    ble_hs_cfg.sm_their_key_dist = BLE_SM_PAIR_KEY_DIST_ENC | BLE_SM_PAIR_KEY_DIST_ID;
    ble_svc_gap_init();
    ble_svc_gatt_init();
    if (ble_gatts_count_cfg(gatt_svcs) != 0 || ble_gatts_add_svcs(gatt_svcs) != 0) return ESP_FAIL;
    ble_svc_gap_device_name_set("Glasses");
    ble_store_config_init(); /* persists bonds to NVS */
    nimble_port_freertos_init(host_task);
    return ESP_OK;
}
