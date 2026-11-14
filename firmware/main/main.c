/* Glasses control firmware (ESP32-S3). All device behaviour lives in components/glasses_core
 * (portable, unit-tested on the host); this file only wires it to USB, BLE, GPIO and time. */
#include <stdio.h>
#include <string.h>
#include "app.h"
#include "ble_ring.h"
#include "button_gpio.h"
#include "esp_log.h"
#include "esp_mac.h"
#include "esp_system.h"
#include "esp_task_wdt.h"
#include "esp_timer.h"
#include "flash_store.h"
#include "imu_bno086.h"
#include "temp_sensor.h"
#include "gl_button.h"
#include "gl_frame.h"
#include "nvs_flash.h"
#include "usb_link.h"

static const char *TAG = "glasses";

gl_dev_t g_dev;
SemaphoreHandle_t g_dev_lock;
static gl_rx_t s_rx;
static uint16_t s_event_seq;

uint32_t app_now_ms(void) { return (uint32_t)(esp_timer_get_time() / 1000); }

/* Device -> host event (called with g_dev_lock held). */
static void emit_event(void *ctx, uint16_t msg, const uint8_t *payload, size_t len) {
    (void)ctx;
    if (msg == GL_EV_RING_STATUS && len >= 5) { /* the same text the host overlay shows, for the bring-up log */
        gl_ringstatus_t s;
        memset(&s, 0, sizeof s);
        s.state = payload[0]; s.battery = payload[1]; s.reason = payload[2]; s.window_s = payload[3];
        size_t nl = payload[4] < len - 5 ? payload[4] : len - 5;
        if (nl > GL_RING_NAME_MAX) nl = GL_RING_NAME_MAX;
        memcpy(s.name, payload + 5, nl);
        char txt[64];
        if (gl_ringlink_text(&s, txt, sizeof txt)[0]) ESP_LOGI(TAG, "%s", txt);
    }
    uint8_t wire[GL_MAX_WIRE];
    int n = gl_frame_encode(GL_KIND_EVENT, msg, ++s_event_seq, payload, len, wire, sizeof wire);
    if (n > 0) usb_link_write(wire, (size_t)n);
}

/* CDC bytes -> frames -> requests. */
static void on_usb_rx(const uint8_t *data, size_t len) {
    gl_lock();
    for (size_t i = 0; i < len; i++) {
        gl_frame_t f;
        gl_rx_result_t r = gl_rx_push(&s_rx, data[i], &f);
        g_dev.rx_bad_frames = s_rx.bad_frames;
        if (r != GL_RX_FRAME || f.kind != GL_KIND_REQUEST) continue;
        uint8_t resp[GL_MAX_PAYLOAD];
        size_t rn = 0;
        gl_dev_handle(&g_dev, app_now_ms(), &f, resp, &rn);
        uint8_t wire[GL_MAX_WIRE];
        int n = gl_frame_encode(GL_KIND_RESPONSE, f.msg, f.seq, resp, rn, wire, sizeof wire);
        if (n > 0) usb_link_write(wire, (size_t)n);
    }
    gl_unlock();
}

/* 10 ms: button; 50 ms: lease, thermal, video-format detection; watchdog fed here. */
static void control_task(void *arg) {
    (void)arg;
    esp_task_wdt_add(NULL);
    gl_button_t btn;
    gl_button_init(&btn);
    uint32_t last_slow = 0;
    uint8_t last_detected = 0xFF;
    for (;;) {
        uint32_t now = app_now_ms();
        int b = gl_button_update(&btn, now, button_gpio_pressed());
        gl_lock();
        gl_dev_button_level(&g_dev, now, btn.level); /* holds: 5 s opens ring pairing, 10 s forgets the ring */
        if (b >= 0) {
            ESP_LOGI(TAG, "button: %s%s", b == GL_BTN_CLICK ? "click" : b == GL_BTN_DOUBLE ? "double" : b == GL_BTN_LONG ? "long" : "?", g_dev.host_owned ? " (hosted: forwarded)" : " (standalone: acts)");
            gl_dev_button_input(&g_dev, now, (uint8_t)b);
        }
        if (now - last_slow >= 50) {
            last_slow = now;
            gl_dev_tick(&g_dev, now);
            uint8_t det = 0;
            uint16_t w = 0, h = 0, hz = 0;
            if (g_dev.drv.bridge.get_detected(g_dev.drv.bridge.ctx, &det, &w, &h, &hz) == 0 && det != last_detected) {
                last_detected = det;
                gl_dev_video_changed(&g_dev, det, w, h, hz);
            }
        }
        gl_unlock();
        esp_task_wdt_reset();
        vTaskDelay(pdMS_TO_TICKS(10));
    }
}

static uint32_t boot_now(void *ctx) { (void)ctx; return app_now_ms(); }

/* Orderly restart: write pending settings now (a power cut loses at most the last 2 s of changes). */
static void shutdown_flush(void) {
    if (g_dev_lock && xSemaphoreTake(g_dev_lock, pdMS_TO_TICKS(200)) == pdTRUE) {
        gl_dev_flush(&g_dev);
        xSemaphoreGive(g_dev_lock);
    }
}

void app_main(void) {
    esp_err_t e = nvs_flash_init();
    if (e == ESP_ERR_NVS_NO_FREE_PAGES || e == ESP_ERR_NVS_NEW_VERSION_FOUND) {
        ESP_ERROR_CHECK(nvs_flash_erase());
        e = nvs_flash_init();
    }
    ESP_ERROR_CHECK(e);

    g_dev_lock = xSemaphoreCreateMutex();
    gl_rx_init(&s_rx);

    /* TODO(datasheet): replace gl_stub_drivers with real panel/bridge/dimming/IMU/temp drivers
     * and an NVS/flash-backed store (A/B calibration sectors, spec §4). */
    gl_drivers_t drv;
    gl_stub_drivers(&drv);
    /* the real orientation sensor comes up in its own task (does not delay boot); no sensor = orientation off */
    imu_bno086_init(&drv.imu);
    temp_sensor_init(&drv.temp);
    if (flash_store_init(&drv.store) != 0) ESP_LOGE(TAG, "no flash store: settings will not persist this boot");
    gl_dev_init(&g_dev, &drv, emit_event, NULL, app_now_ms());

    /* STANDALONE-usable before anything else is brought up (BLE below does not block it) */
    {
        gl_dev_start(&g_dev, boot_now, NULL);
        ESP_LOGI(TAG, "boot: usable %u ms after app start (budget %u ms incl. ~%u ms ROM+bootloader estimate)", (unsigned)g_dev.boot_ready_ms, GL_BOOT_BUDGET_MS, GL_BOOT_ROM_ESTIMATE_MS);
    }

    ESP_LOGI(TAG, "settings: dimming=%u mapping[tap]=%u bonded_ring=%s%s%s", g_dev.persisted_dimming, g_dev.mapping[GL_RING_TAP], g_dev.ring.bond.present ? g_dev.ring.bond.name : "none", g_dev.store_fault ? "  STORE FAULT (defaults used)" : "", "");
    uint8_t mac[6];
    esp_read_mac(mac, ESP_MAC_WIFI_STA);
    snprintf(g_dev.serial, sizeof g_dev.serial, "GL-%02X%02X%02X%02X", mac[2], mac[3], mac[4], mac[5]);
    g_dev.reset_reason = esp_reset_reason() == ESP_RST_TASK_WDT || esp_reset_reason() == ESP_RST_WDT ? 1
                         : esp_reset_reason() == ESP_RST_BROWNOUT                                   ? 2
                         : esp_reset_reason() == ESP_RST_SW                                         ? 3
                                                                                                    : 0;

    esp_register_shutdown_handler(shutdown_flush);
    button_gpio_init();
    ESP_ERROR_CHECK(usb_link_init(on_usb_rx));
    ESP_ERROR_CHECK(ble_ring_init());
    xTaskCreate(control_task, "control", 4096, NULL, 5, NULL);
    ESP_LOGI(TAG, "ready: %s (STANDALONE until a host claims)", g_dev.serial);
}
