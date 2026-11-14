#pragma once
/* All board-specific pins in one place. The defaults are the BOOT button of the common dev kits:
 * ESP32-S3-DevKitC-1 GPIO0, ESP32-C3-DevKitM-1 GPIO9 (both active low). Change here for your wiring. */
#include "sdkconfig.h"
#if CONFIG_IDF_TARGET_ESP32C3
#define RING_BUTTON_GPIO 9
#else
#define RING_BUTTON_GPIO 0
#endif
#define RING_BUTTON_ACTIVE_LOW 1
