#ifndef BLE_CENTRAL_H
#define BLE_CENTRAL_H
#include "esp_err.h"
/* BLE central: connects to the bonded ring (or, while the pairing window is open, to a new one that
 * advertises the ring service or the HID service), bonds with LE Secure Connections, discovers the
 * ring service (events, battery, version) or the HID reports, and feeds gl_dev. Runs inside the NimBLE
 * host task; call ble_central_start() from the sync callback and ble_central_poll() every 200 ms. */
void ble_central_start(void);
void ble_central_poll(void);
#endif
