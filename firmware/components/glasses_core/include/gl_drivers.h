/* Hardware driver interfaces. Real implementations are written from datasheets;
 * nothing here knows a register value. Every interface has a stub (gl_stubs.c).
 * TODO(datasheet): panel, bridge, dimming driver, BNO086. */
#ifndef GL_DRIVERS_H
#define GL_DRIVERS_H
#include <stdbool.h>
#include <stdint.h>
#include "gl_calib.h"

#define GL_TEMP_UNAVAILABLE 0x7FFF

typedef struct { int (*set_power)(void *ctx, bool on); int (*set_brightness)(void *ctx, uint16_t permille); void *ctx; } gl_panel_driver_t;

typedef struct {
    /* fmt: 0 auto, 1 2D, 2 side-by-side */
    int (*set_video_format)(void *ctx, uint8_t fmt);
    /* detected: 0 none, 1 2D, 2 SBS */
    int (*get_detected)(void *ctx, uint8_t *detected, uint16_t *w, uint16_t *h, uint16_t *hz);
    int (*set_refresh_hint)(void *ctx, uint16_t hz);
    void *ctx;
} gl_bridge_driver_t;

typedef struct { int (*set_level)(void *ctx, uint16_t driver_permille); void *ctx; } gl_dimming_driver_t;

typedef struct { int (*enable)(void *ctx, bool on, uint16_t rate_hz); int (*recentre)(void *ctx); void *ctx; } gl_imu_driver_t;

typedef struct { int (*read_temp_x10)(void *ctx, int16_t *out); void *ctx; } gl_temp_driver_t;

/* Persistent storage (NVS / flash sectors). */
typedef struct {
    int (*save_calib)(void *ctx, const gl_calib_t *c);
    int (*load_calib)(void *ctx, gl_calib_t *c); /* 0 ok, <0 none valid */
    int (*save_dimming)(void *ctx, uint16_t permille);
    int (*load_dimming)(void *ctx, uint16_t *permille);
    void *ctx;
} gl_store_t;

typedef struct {
    gl_panel_driver_t panel;
    gl_bridge_driver_t bridge;
    gl_dimming_driver_t dimming;
    gl_imu_driver_t imu;
    gl_temp_driver_t temp;
    gl_store_t store;
} gl_drivers_t;

/* Stub implementations: succeed and remember values in RAM. */
void gl_stub_drivers(gl_drivers_t *d);
/* Forget everything the stub store remembers (tests; simulates erased flash). */
void gl_stub_reset(void);
#endif
