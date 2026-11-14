#include "imu_bno086.h"
#include <math.h>
#include <string.h>
#include "board_config.h"
#include "driver/gpio.h"
#include "driver/spi_master.h"
#include "esp_log.h"
#include "esp_timer.h"
#include "freertos/FreeRTOS.h"
#include "freertos/task.h"
#include "sh2.h"
#include "sh2_SensorValue.h"
#include "sh2_err.h"
#include "usb_link.h"

static const char *TAG = "bno086";

static spi_device_handle_t s_spi;
static TaskHandle_t s_task;
static volatile uint32_t s_int_time_us;
static volatile bool s_want_on, s_dirty, s_tare;
static volatile uint16_t s_rate_hz = 400;
static volatile float s_rate_meas;
static bool s_cfg_on;
static uint8_t s_seq;
static uint32_t s_count, s_win_start_ms;

static uint32_t now_us(void) { return (uint32_t)esp_timer_get_time(); }

static void IRAM_ATTR int_isr(void *arg) {
    (void)arg;
    s_int_time_us = (uint32_t)esp_timer_get_time();
    BaseType_t hp = pdFALSE;
    if (s_task) vTaskNotifyGiveFromISR(s_task, &hp);
    if (hp) portYIELD_FROM_ISR();
}

/* ───── SH-2 HAL over SPI (mode 3). The hub signals data with H_INTN low; a host write needs WAKE low first. ───── */

static int hal_open(sh2_Hal_t *self) {
    (void)self;
    gpio_set_level(GL_BNO_WAKE_GPIO, 1);
    gpio_set_level(GL_BNO_RST_GPIO, 0);
    vTaskDelay(pdMS_TO_TICKS(10));
    gpio_set_level(GL_BNO_RST_GPIO, 1); /* WAKE high while NRST rises selects SPI */
    vTaskDelay(pdMS_TO_TICKS(300));     /* the hub announces itself with INT low once up */
    return SH2_OK;
}

static void hal_close(sh2_Hal_t *self) {
    (void)self;
    gpio_set_level(GL_BNO_RST_GPIO, 0);
}

static int hal_read(sh2_Hal_t *self, uint8_t *buf, unsigned len, uint32_t *t_us) {
    (void)self;
    if (gpio_get_level(GL_BNO_INT_GPIO) != 0) return 0; /* nothing pending */
    spi_transaction_t t = {.length = 32, .rxlength = 32, .flags = SPI_TRANS_CS_KEEP_ACTIVE};
    uint8_t hdr[4] = {0};
    t.rx_buffer = hdr;
    if (spi_device_polling_transmit(s_spi, &t) != ESP_OK) return 0;
    unsigned n = (unsigned)(hdr[0] | ((hdr[1] & 0x7F) << 8));
    if (n < 4 || n > len) { /* garbage or too big: finish the transaction and drop it */
        spi_transaction_t d = {.length = 0};
        spi_device_polling_transmit(s_spi, &d);
        return 0;
    }
    memcpy(buf, hdr, 4);
    if (n > 4) {
        spi_transaction_t p = {.length = (n - 4) * 8, .rxlength = (n - 4) * 8, .rx_buffer = buf + 4};
        if (spi_device_polling_transmit(s_spi, &p) != ESP_OK) return 0;
    } else {
        spi_transaction_t d = {.length = 0};
        spi_device_polling_transmit(s_spi, &d);
    }
    *t_us = s_int_time_us;
    return (int)n;
}

static int hal_write(sh2_Hal_t *self, uint8_t *buf, unsigned len) {
    (void)self;
    gpio_set_level(GL_BNO_WAKE_GPIO, 0); /* wake the hub */
    int64_t t0 = esp_timer_get_time();
    while (gpio_get_level(GL_BNO_INT_GPIO) != 0 && esp_timer_get_time() - t0 < 20000) { /* wait for it */ }
    int ret = 0;
    if (gpio_get_level(GL_BNO_INT_GPIO) == 0) {
        spi_transaction_t t = {.length = len * 8, .tx_buffer = buf};
        ret = spi_device_polling_transmit(s_spi, &t) == ESP_OK ? (int)len : 0;
    }
    gpio_set_level(GL_BNO_WAKE_GPIO, 1);
    return ret;
}

static uint32_t hal_time(sh2_Hal_t *self) { (void)self; return now_us(); }

static sh2_Hal_t s_hal = {.open = hal_open, .close = hal_close, .read = hal_read, .write = hal_write, .getTimeUs = hal_time};

/* ───── sensor events -> the 12-byte HID orientation report ───── */

static int16_t q15(float v) {
    if (v > 1.0f) v = 1.0f;
    if (v < -1.0f) v = -1.0f;
    return (int16_t)lrintf(v * 32767.0f);
}

static void sensor_cb(void *cookie, sh2_SensorEvent_t *ev) {
    (void)cookie;
    sh2_SensorValue_t v;
    if (sh2_decodeSensorEvent(&v, ev) != SH2_OK || v.sensorId != SH2_GAME_ROTATION_VECTOR) return;
    int16_t q[4] = {q15(v.un.gameRotationVector.real), q15(v.un.gameRotationVector.i), q15(v.un.gameRotationVector.j), q15(v.un.gameRotationVector.k)};
    uint8_t body[12];
    for (int i = 0; i < 4; i++) { body[i * 2] = (uint8_t)q[i]; body[i * 2 + 1] = (uint8_t)((uint16_t)q[i] >> 8); }
    uint16_t ts = (uint16_t)v.timestamp; /* microseconds, wraps */
    body[8] = (uint8_t)ts; body[9] = (uint8_t)(ts >> 8);
    body[10] = 3; /* the game rotation vector has no accuracy estimate: report "high" */
    body[11] = s_seq++;
    usb_link_send_imu(body);
    s_count++;
}

static void event_cb(void *cookie, sh2_AsyncEvent_t *ev) {
    (void)cookie;
    if (ev->eventId == SH2_RESET) { ESP_LOGW(TAG, "sensor hub reset: re-applying the report config"); s_cfg_on = false; s_dirty = true; }
}

static void apply_config(void) {
    sh2_SensorConfig_t c;
    memset(&c, 0, sizeof c);
    bool on = s_want_on;
    c.reportInterval_us = on ? (uint32_t)(1000000u / (s_rate_hz ? s_rate_hz : 400)) : 0;
    int rc = sh2_setSensorConfig(SH2_GAME_ROTATION_VECTOR, &c);
    if (rc != SH2_OK) ESP_LOGW(TAG, "setSensorConfig(%s) failed: %d", on ? "on" : "off", rc);
    else ESP_LOGI(TAG, "game rotation vector %s%s (interval %u us)", on ? "on" : "off", on ? "" : "", (unsigned)c.reportInterval_us);
    s_cfg_on = on;
    s_count = 0;
    s_win_start_ms = (uint32_t)(esp_timer_get_time() / 1000);
}

static esp_err_t hw_bringup(void);
static bool s_hw_ok;

static void imu_task(void *arg) {
    (void)arg;
    /* the ~0.5 s sensor start-up happens here, in the background: STANDALONE does not wait for it */
    s_hw_ok = hw_bringup() == ESP_OK;
    if (!s_hw_ok) ESP_LOGW(TAG, "no BNO086: orientation stays off (a host asking for it gets nothing)");
    for (;;) {
        if (!s_hw_ok) { ulTaskNotifyTake(pdTRUE, portMAX_DELAY); s_dirty = s_tare = false; continue; }
        ulTaskNotifyTake(pdTRUE, pdMS_TO_TICKS(10));
        if (s_dirty) { s_dirty = false; apply_config(); }
        if (s_tare) { s_tare = false; sh2_setTareNow(SH2_TARE_Z, SH2_TARE_BASIS_GAMING_ROTATION_VECTOR); ESP_LOGI(TAG, "recentred (yaw tare)"); }
        sh2_service();
        uint32_t ms = (uint32_t)(esp_timer_get_time() / 1000);
        if (s_cfg_on && ms - s_win_start_ms >= 1000) {
            s_rate_meas = (float)s_count * 1000.0f / (float)(ms - s_win_start_ms);
            ESP_LOGI(TAG, "orientation rate %.1f Hz (requested %u)", s_rate_meas, (unsigned)s_rate_hz);
            s_count = 0;
            s_win_start_ms = ms;
        } else if (!s_cfg_on) {
            s_rate_meas = 0;
        }
    }
}

/* ───── gl_imu_driver_t ───── */

static int drv_enable(void *ctx, bool on, uint16_t rate_hz) {
    (void)ctx;
    if (rate_hz) s_rate_hz = rate_hz;
    s_want_on = on;
    s_dirty = true;
    if (s_task) xTaskNotifyGive(s_task);
    return 0;
}

static int drv_recentre(void *ctx) {
    (void)ctx;
    s_tare = true;
    if (s_task) xTaskNotifyGive(s_task);
    return 0;
}

float imu_bno086_rate_hz(void) { return s_rate_meas; }

static esp_err_t hw_bringup(void) {
    gpio_config_t o = {.pin_bit_mask = (1ULL << GL_BNO_RST_GPIO) | (1ULL << GL_BNO_WAKE_GPIO), .mode = GPIO_MODE_OUTPUT};
    gpio_config(&o);
    gpio_set_level(GL_BNO_WAKE_GPIO, 1);
    gpio_set_level(GL_BNO_RST_GPIO, 1);
    gpio_config_t i = {.pin_bit_mask = 1ULL << GL_BNO_INT_GPIO, .mode = GPIO_MODE_INPUT, .pull_up_en = GPIO_PULLUP_ENABLE, .intr_type = GPIO_INTR_NEGEDGE};
    gpio_config(&i);
    spi_bus_config_t bus = {.mosi_io_num = GL_BNO_MOSI_GPIO, .miso_io_num = GL_BNO_MISO_GPIO, .sclk_io_num = GL_BNO_SCK_GPIO, .quadwp_io_num = -1, .quadhd_io_num = -1, .max_transfer_sz = 1100};
    esp_err_t e = spi_bus_initialize(GL_BNO_SPI_HOST, &bus, SPI_DMA_CH_AUTO);
    if (e != ESP_OK) return e;
    spi_device_interface_config_t dev = {.clock_speed_hz = GL_BNO_SPI_HZ, .mode = 3, .spics_io_num = GL_BNO_CS_GPIO, .queue_size = 2};
    e = spi_bus_add_device(GL_BNO_SPI_HOST, &dev, &s_spi);
    if (e != ESP_OK) return e;
    gpio_install_isr_service(0);
    gpio_isr_handler_add(GL_BNO_INT_GPIO, int_isr, NULL);
    if (sh2_open(&s_hal, event_cb, NULL) != SH2_OK) {
        ESP_LOGE(TAG, "BNO086 did not answer (check wiring, PS0/PS1 straps, INT/RST pins in board_config.h)");
        return ESP_ERR_NOT_FOUND;
    }
    sh2_setSensorCallback(sensor_cb, NULL);
    sh2_ProductIds_t ids;
    memset(&ids, 0, sizeof ids);
    if (sh2_getProdIds(&ids) == SH2_OK && ids.numEntries > 0) ESP_LOGI(TAG, "BNO08x part %u, sw %u.%u.%u", (unsigned)ids.entry[0].swPartNumber, ids.entry[0].swVersionMajor, ids.entry[0].swVersionMinor, ids.entry[0].swVersionPatch);
    if (s_want_on) s_dirty = true; /* a host asked before the sensor was up */
    return ESP_OK;
}

esp_err_t imu_bno086_init(gl_imu_driver_t *out) {
    xTaskCreate(imu_task, "imu", 4096, NULL, 6, &s_task);
    out->enable = drv_enable;
    out->recentre = drv_recentre;
    out->ctx = NULL;
    return ESP_OK;
}
