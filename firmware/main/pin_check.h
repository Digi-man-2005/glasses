#pragma once
/* Compile-time guard for GPIO choices on the ESP32-S3-DevKitC-1. The build fails if a configured pin is
 * invalid, reserved for the selected module variant / board revision, or used twice.
 *
 * Always reserved: GPIO 19/20 (native USB), 26-32 (SPI flash, and quad PSRAM), strapping pins 0/3/45/46,
 * 43/44 (UART0 console). Octal-PSRAM modules (R8, R16) additionally reserve 33-37. The on-board RGB LED is
 * GPIO 48 on board v1.0 and GPIO 38 on v1.1. Until the exact module/revision is known the defaults are the
 * conservative ones (octal reserved, both LED pins reserved). Select them in `idf.py menuconfig` ->
 * "Glasses board". */
#include <stdint.h>

#define GL_PIN_BIT(p) (1ULL << (p))
#define GL_RANGE_BITS(a, b) ((GL_PIN_BIT((b) + 1) - 1) & ~(GL_PIN_BIT(a) - 1))

#define GL_RESERVED_ALWAYS (GL_PIN_BIT(19) | GL_PIN_BIT(20) | GL_RANGE_BITS(26, 32) | GL_PIN_BIT(0) | GL_PIN_BIT(3) | GL_PIN_BIT(45) | GL_PIN_BIT(46) | GL_PIN_BIT(43) | GL_PIN_BIT(44))
#define GL_RESERVED_OCTAL_PSRAM GL_RANGE_BITS(33, 37)
#define GL_RESERVED_RGB_V10 GL_PIN_BIT(48)
#define GL_RESERVED_RGB_V11 GL_PIN_BIT(38)

/* module: 0 unknown (conservative), 1 quad flash / no or quad PSRAM (WROOM-1-N4/N8/N16, R2), 2 octal PSRAM (R8, R16) */
#ifndef GL_MODULE_VARIANT
#define GL_MODULE_VARIANT 0
#endif
/* board revision: 0 unknown (conservative), 1 v1.0, 2 v1.1 */
#ifndef GL_BOARD_REV
#define GL_BOARD_REV 0
#endif

#define GL_RESERVED_MASK                                                                                                  \
    (GL_RESERVED_ALWAYS | ((GL_MODULE_VARIANT == 1) ? 0ULL : GL_RESERVED_OCTAL_PSRAM) |                                  \
     ((GL_BOARD_REV == 1) ? GL_RESERVED_RGB_V10 : (GL_BOARD_REV == 2) ? GL_RESERVED_RGB_V11 : (GL_RESERVED_RGB_V10 | GL_RESERVED_RGB_V11)))

#define GL_PIN_VALID(p) ((p) >= 0 && (p) <= 48)
#define GL_PIN_OK(p) (GL_PIN_VALID(p) && !(GL_RESERVED_MASK & GL_PIN_BIT((p) < 0 || (p) > 48 ? 63 : (p))))
#define GL_CHECK_PIN(name, p) _Static_assert(GL_PIN_OK(p), name " is on an invalid or reserved GPIO for the selected module/board revision (see pin_check.h)")
#define GL_CHECK_DISTINCT(an, a, bn, b) _Static_assert((a) != (b), an " and " bn " are configured on the same GPIO")
