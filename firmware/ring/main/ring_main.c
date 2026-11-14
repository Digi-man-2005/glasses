/* Stand-in ring: button -> portable gesture engine -> BLE. See firmware/ring/CMakeLists.txt. */
#include <string.h>
#include "board_config.h"
#include "driver/gpio.h"
#include "esp_log.h"
#include "esp_timer.h"
#include "freertos/FreeRTOS.h"
#include "freertos/task.h"
#include "nvs.h"
#include "nvs_flash.h"
#include "rc_app.h"
#include "ring_ble.h"

static const char *TAG = "ring";
static rc_app_t s_app;
static portMUX_TYPE s_lock = portMUX_INITIALIZER_UNLOCKED;
static volatile int s_script = -1;
static volatile bool s_script_req;

static uint32_t now_ms(void) { return (uint32_t)(esp_timer_get_time() / 1000); }

/* ---- config persisted in NVS (validated; a damaged value falls back to the defaults) ---- */
static void load_config(rc_config_t *c) {
    rc_config_defaults(c);
    nvs_handle_t h;
    if (nvs_open("ring", NVS_READONLY, &h) != ESP_OK) return;
    uint8_t b[RC_CONFIG_LEN];
    size_t n = sizeof b;
    if (nvs_get_blob(h, "cfg", b, &n) == ESP_OK) {
        rc_config_t t;
        if (rc_config_decode(b, n, &t)) *c = t;
    }
    nvs_close(h);
}

static void save_config(const rc_config_t *c) {
    nvs_handle_t h;
    if (nvs_open("ring", NVS_READWRITE, &h) != ESP_OK) return;
    uint8_t b[RC_CONFIG_LEN];
    rc_config_encode(c, b);
    nvs_set_blob(h, "cfg", b, sizeof b);
    nvs_commit(h);
    nvs_close(h);
}

static void on_config(const rc_config_t *c) {
    taskENTER_CRITICAL(&s_lock);
    rc_app_set_config(&s_app, c);
    taskEXIT_CRITICAL(&s_lock);
    save_config(c);
}

static void on_control(uint8_t cmd, uint8_t arg) {
    if (cmd == 1) { s_script = arg; s_script_req = true; } /* scripted gesture */
}

static bool button(void) { return gpio_get_level(RING_BUTTON_GPIO) == (RING_BUTTON_ACTIVE_LOW ? 0 : 1); }

static void send_all(const rc_event_t *ev, int n) {
    for (int i = 0; i < n; i++) ring_ble_send(&ev[i]);
}

static void ring_task(void *arg) {
    (void)arg;
    uint32_t down_since = 0;
    bool was_down = false, fired = false;
    for (;;) {
        uint32_t now = now_ms();
        bool down = button();
        if (s_script_req) {
            s_script_req = false;
            taskENTER_CRITICAL(&s_lock);
            rc_app_script_start(&s_app, s_script, now);
            taskEXIT_CRITICAL(&s_lock);
        }
        rc_event_t ev[RC_APP_MAX_OUT];
        taskENTER_CRITICAL(&s_lock);
        int n = rc_app_update(&s_app, now, down, ev);
        taskEXIT_CRITICAL(&s_lock);
        send_all(ev, n);

        /* while NOT connected: hold 5 s = pairing mode, hold 10 s = forget the bond */
        if (down && !was_down) { down_since = now; fired = false; }
        if (down && !ring_ble_connected() && !fired) {
            if (now - down_since >= 10000) { fired = true; ring_ble_forget(); ESP_LOGI(TAG, "bond forgotten"); }
        }
        if (!down && was_down && !fired && !ring_ble_connected() && now - down_since >= 5000) {
            ring_ble_pairing_mode();
            ESP_LOGI(TAG, "pairing mode (60 s)");
        }
        was_down = down;
        vTaskDelay(pdMS_TO_TICKS(5));
    }
}

void app_main(void) {
    esp_err_t e = nvs_flash_init();
    if (e == ESP_ERR_NVS_NO_FREE_PAGES || e == ESP_ERR_NVS_NEW_VERSION_FOUND) {
        ESP_ERROR_CHECK(nvs_flash_erase());
        e = nvs_flash_init();
    }
    ESP_ERROR_CHECK(e);
    gpio_config_t c = {
        .pin_bit_mask = 1ULL << RING_BUTTON_GPIO,
        .mode = GPIO_MODE_INPUT,
        .pull_up_en = RING_BUTTON_ACTIVE_LOW ? GPIO_PULLUP_ENABLE : GPIO_PULLUP_DISABLE,
        .pull_down_en = RING_BUTTON_ACTIVE_LOW ? GPIO_PULLDOWN_DISABLE : GPIO_PULLDOWN_ENABLE,
    };
    gpio_config(&c);
    rc_config_t cfg;
    load_config(&cfg);
    rc_app_init(&s_app, &cfg);
    ring_ble_set_initial_config(&cfg);
    ring_ble_set_config_cb(on_config);
    ring_ble_set_control_cb(on_control);
    ESP_ERROR_CHECK(ring_ble_init());
    xTaskCreate(ring_task, "ring", 4096, NULL, 5, NULL);
    ESP_LOGI(TAG, "stand-in ring ready: protocol %d.%d", RC_PROTO_MAJOR, RC_PROTO_MINOR);
}
