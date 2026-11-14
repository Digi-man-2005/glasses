#pragma once
#include "esp_err.h"
#include "gl_drivers.h"

/* BNO086 game-rotation-vector driver over SPI using the vendored CEVA SH-2 library (components/sh2).
 * imu_bno086_init() returns at once; the bus and the hub come up in the IMU task (~0.5 s) so the STANDALONE boot
 * does not wait for them. With no sensor wired the task says so and orientation stays off. enable()/recentre() are asynchronous: they are applied by the IMU task,
 * because the SH-2 library is single-threaded. Orientation goes out as the 12-byte HID report (spec §7). */
esp_err_t imu_bno086_init(gl_imu_driver_t *out);
/* The measured report rate over the last second (Hz), 0 when disabled; for the bring-up checklist. */
float imu_bno086_rate_hz(void);
