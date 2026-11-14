/* STAND-IN temperature source: the ESP32-S3 on-die sensor. It measures the CHIP, not the panel, so it is only a
 * placeholder for the real NTC next to the panel (TODO(hardware)); the log says so. It feeds gl_temp_driver_t so the
 * thermal policy runs end to end on the bench. */
#include "temp_sensor.h"
#include <math.h>
#include "driver/temperature_sensor.h"
#include "esp_log.h"

static const char *TAG = "temp";
static temperature_sensor_handle_t s_h;

static int read_x10(void *ctx, int16_t *out) {
    (void)ctx;
    float c;
    if (!s_h || temperature_sensor_get_celsius(s_h, &c) != ESP_OK) return -1;
    *out = (int16_t)lrintf(c * 10.0f);
    return 0;
}

void temp_sensor_init(gl_temp_driver_t *out) {
    temperature_sensor_config_t cfg = TEMPERATURE_SENSOR_CONFIG_DEFAULT(10, 80);
    if (temperature_sensor_install(&cfg, &s_h) != ESP_OK || temperature_sensor_enable(s_h) != ESP_OK) {
        ESP_LOGW(TAG, "on-die temperature sensor unavailable: thermal protection has no input");
        s_h = NULL;
        return;
    }
    ESP_LOGW(TAG, "using the ESP32-S3 ON-DIE sensor as a stand-in: it measures the chip, NOT the panel (TODO(hardware))");
    out->read_temp_x10 = read_x10;
    out->ctx = NULL;
}
