#ifndef USB_LINK_H
#define USB_LINK_H
#include <stddef.h>
#include <stdint.h>
#include "esp_err.h"

typedef void (*usb_rx_cb)(const uint8_t *data, size_t len);
/* Bring up the composite device: CDC-ACM control channel + HID orientation report. */
esp_err_t usb_link_init(usb_rx_cb on_rx);
/* Queue bytes on the CDC channel (drops silently if the host is not attached). */
void usb_link_write(const uint8_t *data, size_t len);
/* Orientation report body (12 bytes after the report ID; see spec §7). */
void usb_link_send_imu(const uint8_t body[12]);
#endif
