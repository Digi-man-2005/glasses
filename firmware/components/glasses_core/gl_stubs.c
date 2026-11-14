/* Stub drivers: RAM only. Replace each with a real driver (TODO(datasheet)). */
#include "gl_drivers.h"
#include <string.h>

static int ok0(void *c) { (void)c; return 0; }
static int power(void *c, bool on) { (void)c; (void)on; return 0; }
static int u16(void *c, uint16_t v) { (void)c; (void)v; return 0; }
static int vf(void *c, uint8_t f) { (void)c; (void)f; return 0; }
static int det(void *c, uint8_t *d, uint16_t *w, uint16_t *h, uint16_t *hz) { (void)c; *d = 1; *w = 1920; *h = 1080; *hz = 60; return 0; }
static int imu_en(void *c, bool on, uint16_t r) { (void)c; (void)on; (void)r; return 0; }
static int temp(void *c, int16_t *t) { (void)c; (void)t; return -1; /* no sensor: keep last value */ }

static gl_calib_t stored;
static bool have_calib;
static gl_settings_t stored_set;
static bool have_set;
static int save_c(void *c, const gl_calib_t *x) { (void)c; stored = *x; have_calib = true; return 0; }
static int load_c(void *c, gl_calib_t *x) { (void)c; if (!have_calib) return -1; *x = stored; return 0; }
static int save_s(void *c, const gl_settings_t *x) { (void)c; stored_set = *x; have_set = true; return 0; }
static int load_s(void *c, gl_settings_t *x) { (void)c; if (!have_set) return -1; *x = stored_set; return 0; }

void gl_stub_reset(void) { memset(&stored, 0, sizeof stored); have_calib = false; have_set = false; memset(&stored_set, 0, sizeof stored_set); }

void gl_stub_drivers(gl_drivers_t *d) {
    memset(d, 0, sizeof *d);
    d->panel.set_power = power;
    d->panel.set_brightness = u16;
    d->bridge.set_video_format = vf;
    d->bridge.get_detected = det;
    d->bridge.set_refresh_hint = u16;
    d->dimming.set_level = u16;
    d->imu.enable = imu_en;
    d->imu.recentre = (int (*)(void *))ok0;
    d->temp.read_temp_x10 = temp;
    d->store.save_calib = save_c;
    d->store.load_calib = load_c;
    d->store.save_settings = save_s;
    d->store.load_settings = load_s;
}
