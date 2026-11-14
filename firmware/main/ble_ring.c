/* BLE peripheral: the ring pairs DIRECTLY with the glasses.
 *  - ring_event characteristic: write one byte = ring event kind (spec §6).
 *  - settings service: mode, dimming, brightness, video_format.
 * Ownership rule (spec §5): settings writes are refused while a host owns control, and
 * ring events go through gl_dev_ring_input (forwarded when hosted, acted on otherwise).
 * TODO(uuid): UUIDs are placeholders. TODO(hogp): HID-over-GATT ring input is not done;
 * only the custom ring_event characteristic is implemented. */
#include "ble_ring.h"
#include "app.h"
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

#define UUID128(n) BLE_UUID128_DECLARE(0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0xA0, 0x00, 0x47, n)
static const ble_uuid128_t svc_settings = BLE_UUID128_INIT(0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0xA0, 0x00, 0x47, 0x01);
static const ble_uuid128_t chr_ring = BLE_UUID128_INIT(0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0xA0, 0x00, 0x47, 0x02);
static const ble_uuid128_t chr_mode = BLE_UUID128_INIT(0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0xA0, 0x00, 0x47, 0x03);
static const ble_uuid128_t chr_dim = BLE_UUID128_INIT(0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0xA0, 0x00, 0x47, 0x04);
static const ble_uuid128_t chr_bri = BLE_UUID128_INIT(0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0xA0, 0x00, 0x47, 0x05);
static const ble_uuid128_t chr_vf = BLE_UUID128_INIT(0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0xA0, 0x00, 0x47, 0x06);

#define ATT_ERR_HOST_OWNS 0x80

static int ring_write(uint16_t ch, uint16_t ah, struct ble_gatt_access_ctxt *ctxt, void *arg) {
    (void)ch; (void)ah; (void)arg;
    if (ctxt->op != BLE_GATT_ACCESS_OP_WRITE_CHR || OS_MBUF_PKTLEN(ctxt->om) != 1) return BLE_ATT_ERR_INVALID_ATTR_VALUE_LEN;
    uint8_t kind;
    os_mbuf_copydata(ctxt->om, 0, 1, &kind);
    if (kind >= GL_RING_KINDS) return BLE_ATT_ERR_UNLIKELY;
    gl_lock();
    gl_dev_ring_input(&g_dev, app_now_ms(), kind);
    gl_unlock();
    return 0;
}

/* arg = which message to use for the write (GL_MSG_SET_*), value size 1 or 2 bytes */
static int setting_access(uint16_t ch, uint16_t ah, struct ble_gatt_access_ctxt *ctxt, void *arg) {
    (void)ch; (void)ah;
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

static const struct ble_gatt_svc_def gatt_svcs[] = {
    {.type = BLE_GATT_SVC_TYPE_PRIMARY,
     .uuid = &svc_settings.u,
     .characteristics = (struct ble_gatt_chr_def[]){
         {.uuid = &chr_ring.u, .access_cb = ring_write, .flags = BLE_GATT_CHR_F_WRITE | BLE_GATT_CHR_F_WRITE_NO_RSP | BLE_GATT_CHR_F_WRITE_ENC},
         {.uuid = &chr_mode.u, .access_cb = setting_access, .arg = (void *)(uintptr_t)GL_MSG_SET_MODE, .flags = BLE_GATT_CHR_F_READ | BLE_GATT_CHR_F_WRITE | BLE_GATT_CHR_F_WRITE_ENC},
         {.uuid = &chr_dim.u, .access_cb = setting_access, .arg = (void *)(uintptr_t)GL_MSG_SET_DIMMING, .flags = BLE_GATT_CHR_F_READ | BLE_GATT_CHR_F_WRITE | BLE_GATT_CHR_F_WRITE_ENC},
         {.uuid = &chr_bri.u, .access_cb = setting_access, .arg = (void *)(uintptr_t)GL_MSG_SET_BRIGHTNESS, .flags = BLE_GATT_CHR_F_READ | BLE_GATT_CHR_F_WRITE | BLE_GATT_CHR_F_WRITE_ENC},
         {.uuid = &chr_vf.u, .access_cb = setting_access, .arg = (void *)(uintptr_t)GL_MSG_SET_VIDEO_FORMAT, .flags = BLE_GATT_CHR_F_READ | BLE_GATT_CHR_F_WRITE | BLE_GATT_CHR_F_WRITE_ENC},
         {0}}},
    {0}};

static void advertise(void);

static int gap_event(struct ble_gap_event *ev, void *arg) {
    (void)arg;
    switch (ev->type) {
    case BLE_GAP_EVENT_CONNECT:
        ESP_LOGI(TAG, "connect status=%d", ev->connect.status);
        if (ev->connect.status == 0) {
            gl_lock(); g_dev.ring_connected = true; gl_unlock();
            struct ble_gap_conn_desc d;
            if (ble_gap_conn_find(ev->connect.conn_handle, &d) == 0 && !d.sec_state.encrypted) ble_gap_security_initiate(ev->connect.conn_handle);
        } else {
            advertise();
        }
        break;
    case BLE_GAP_EVENT_DISCONNECT:
        gl_lock(); g_dev.ring_connected = false; gl_unlock();
        advertise(); /* a bonded ring reconnects on its own */
        break;
    case BLE_GAP_EVENT_ADV_COMPLETE:
        advertise();
        break;
    case BLE_GAP_EVENT_REPEAT_PAIRING: { /* peer lost its bond: replace ours */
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

static void on_sync(void) {
    ble_hs_id_infer_auto(0, &s_own_addr_type);
    advertise();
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
    ble_hs_cfg.sm_sc = 1;
    ble_hs_cfg.sm_mitm = 0; /* ring has no display; just-works pairing, bonded */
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
