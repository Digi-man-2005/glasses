#pragma once
/* ALL board-specific pins in one header (ESP32-S3-DevKitC-1 defaults). Change here to match your wiring;
 * docs/bringup.md has the wiring table. Avoid: GPIO0/3/45/46 (strapping), 19/20 (USB), 26-37 (flash/PSRAM). */

/* The single user button, to GND with the internal pull-up. */
#define GL_BUTTON_GPIO 4
#define GL_BUTTON_ACTIVE_LOW 1

/* BNO086 on SPI2 (SPI mode: PS1 = 3V3, PS0/WAKE = driven by GL_BNO_WAKE_GPIO, high at reset). */
#define GL_BNO_SPI_HOST SPI2_HOST
#define GL_BNO_SCK_GPIO 12
#define GL_BNO_MOSI_GPIO 11
#define GL_BNO_MISO_GPIO 13
#define GL_BNO_CS_GPIO 10
#define GL_BNO_INT_GPIO 14  /* H_INTN: active low data-ready */
#define GL_BNO_RST_GPIO 21  /* NRST: active low */
#define GL_BNO_WAKE_GPIO 47 /* PS0/WAKE: low wakes the hub for a host write */
#define GL_BNO_SPI_HZ 3000000
