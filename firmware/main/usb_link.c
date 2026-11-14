/* USB composite: CDC-ACM (control protocol) + HID (orientation, report ID 1). */
#include "usb_link.h"
#include "app.h"
#include "esp_log.h"
#include "tinyusb.h"
#include "tusb_cdc_acm.h"

static const char *TAG = "usb";
static usb_rx_cb s_rx;

enum { ITF_NUM_CDC = 0, ITF_NUM_CDC_DATA, ITF_NUM_HID, ITF_NUM_TOTAL };
#define EPNUM_CDC_NOTIF 0x81
#define EPNUM_CDC_OUT 0x02
#define EPNUM_CDC_IN 0x82
#define EPNUM_HID 0x83

/* Vendor-defined input report: ID 1, 12 bytes (qw,qx,qy,qz i16; ts_us u16; accuracy u8; seq u8). */
static const uint8_t hid_report_desc[] = {
    0x06, 0x00, 0xFF, /* usage page: vendor 0xFF00 */
    0x09, 0x01,       /* usage */
    0xA1, 0x01,       /* collection: application */
    0x85, 0x01,       /*   report ID 1 */
    0x09, 0x02,       /*   usage */
    0x15, 0x00,       /*   logical min 0 */
    0x26, 0xFF, 0x00, /*   logical max 255 */
    0x75, 0x08,       /*   report size 8 */
    0x95, 0x0C,       /*   report count 12 */
    0x81, 0x02,       /*   input (data, var, abs) */
    0xC0};

#define CONFIG_TOTAL_LEN (TUD_CONFIG_DESC_LEN + TUD_CDC_DESC_LEN + TUD_HID_DESC_LEN)

static const uint8_t cfg_desc[] = {
    TUD_CONFIG_DESCRIPTOR(1, ITF_NUM_TOTAL, 0, CONFIG_TOTAL_LEN, 0, 100),
    TUD_CDC_DESCRIPTOR(ITF_NUM_CDC, 4, EPNUM_CDC_NOTIF, 8, EPNUM_CDC_OUT, EPNUM_CDC_IN, 64),
    TUD_HID_DESCRIPTOR(ITF_NUM_HID, 5, HID_ITF_PROTOCOL_NONE, sizeof(hid_report_desc), EPNUM_HID, 16, 1),
};

static const tusb_desc_device_t dev_desc = {
    .bLength = sizeof(tusb_desc_device_t),
    .bDescriptorType = TUSB_DESC_DEVICE,
    .bcdUSB = 0x0200,
    .bDeviceClass = TUSB_CLASS_MISC,
    .bDeviceSubClass = MISC_SUBCLASS_COMMON,
    .bDeviceProtocol = MISC_PROTOCOL_IAD,
    .bMaxPacketSize0 = CFG_TUD_ENDPOINT0_SIZE,
    .idVendor = GL_USB_VID,
    .idProduct = GL_USB_PID,
    .bcdDevice = 0x0100,
    .iManufacturer = 1,
    .iProduct = 2,
    .iSerialNumber = 3,
    .bNumConfigurations = 1,
};

static const char *str_desc[] = {
    (char[]){0x09, 0x04}, /* English */
    "Glasses",            /* manufacturer (placeholder) */
    "Glasses Control",    /* product */
    "000001",             /* serial: TODO(serial) derive from eFuse MAC */
    "Glasses Control",    /* CDC interface */
    "Glasses Orientation",/* HID interface */
};

/* Unplug or suspend: the host is gone; the firmware takes over immediately (spec §5). */
void tud_umount_cb(void) {
    ESP_LOGW(TAG, "usb unmounted: STANDALONE takes over now");
    gl_lock();
    gl_dev_host_lost(&g_dev, app_now_ms());
    gl_unlock();
}
void tud_suspend_cb(bool remote_wakeup_en) {
    (void)remote_wakeup_en;
    ESP_LOGW(TAG, "usb suspended: STANDALONE takes over now");
    gl_lock();
    gl_dev_host_lost(&g_dev, app_now_ms());
    gl_unlock();
}

uint8_t const *tud_hid_descriptor_report_cb(uint8_t instance) {
    (void)instance;
    return hid_report_desc;
}
uint16_t tud_hid_get_report_cb(uint8_t instance, uint8_t report_id, hid_report_type_t type, uint8_t *buf, uint16_t len) {
    (void)instance; (void)report_id; (void)type; (void)buf; (void)len;
    return 0;
}
void tud_hid_set_report_cb(uint8_t instance, uint8_t report_id, hid_report_type_t type, uint8_t const *buf, uint16_t len) {
    (void)instance; (void)report_id; (void)type; (void)buf; (void)len;
}

static void cdc_rx(int itf, cdcacm_event_t *event) {
    (void)event;
    uint8_t buf[64];
    size_t n = 0;
    if (tinyusb_cdcacm_read(itf, buf, sizeof buf, &n) == ESP_OK && n && s_rx) s_rx(buf, n);
}

esp_err_t usb_link_init(usb_rx_cb on_rx) {
    s_rx = on_rx;
    const tinyusb_config_t tusb_cfg = {
        .device_descriptor = &dev_desc,
        .string_descriptor = str_desc,
        .string_descriptor_count = sizeof str_desc / sizeof str_desc[0],
        .external_phy = false,
        .configuration_descriptor = cfg_desc,
    };
    esp_err_t e = tinyusb_driver_install(&tusb_cfg);
    if (e != ESP_OK) { ESP_LOGE(TAG, "tinyusb install failed: %s", esp_err_to_name(e)); return e; }
    const tinyusb_config_cdcacm_t acm = {
        .usb_dev = TINYUSB_USBDEV_0,
        .cdc_port = TINYUSB_CDC_ACM_0,
        .rx_unread_buf_sz = 256,
        .callback_rx = cdc_rx,
    };
    return tusb_cdc_acm_init(&acm);
}

void usb_link_write(const uint8_t *data, size_t len) {
    if (!tud_mounted()) return;
    size_t off = 0;
    while (off < len) {
        size_t q = tinyusb_cdcacm_write_queue(TINYUSB_CDC_ACM_0, data + off, len - off);
        if (q == 0) break; /* host not draining: drop rather than block the control task */
        off += q;
    }
    tinyusb_cdcacm_write_flush(TINYUSB_CDC_ACM_0, 0);
}

void usb_link_send_imu(const uint8_t body[12]) {
    if (tud_mounted() && tud_hid_ready()) tud_hid_report(1, body, 12);
}
