/* HID-over-GATT fallback: any bonded BLE remote/ring that reports keyboard or consumer-control keys can
 * drive the glasses. A table maps a learned HID usage to an input (BUTTON = recognised by the same
 * gesture engine the ring uses, or a direct swipe up/down). Learn mode binds the next pressed usage.
 * Portable and host-tested; the BLE glue only delivers input reports. */
#ifndef GL_HID_H
#define GL_HID_H
#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>
#include "gl_store.h"
#include "rc_gesture.h"

typedef struct gl_dev gl_dev_t;

#define GL_HID_MAX_DOWN 8
#define GL_HID_LEARN_MS 15000u

typedef struct {
    rc_gesture_t g;
    uint16_t down[GL_HID_MAX_DOWN]; /* usages currently held (from the last report) */
    uint8_t n_down;
    bool level;                     /* a BUTTON-target usage is held */
    uint8_t seq;                    /* sequence numbers for the events this adapter produces */
    int8_t learn_target;            /* -1 off, else GL_HID_* */
    uint32_t learn_until;
    uint32_t unsupported;           /* reports we could not interpret */
} gl_hid_t;

void gl_hid_init(gl_hid_t *h, const rc_config_t *cfg);
/* One input report from the device (value of a HID Report characteristic, without the report id).
 * 8 bytes = keyboard boot layout (modifier, reserved, 6 keys); 2 bytes = one 16-bit consumer usage.
 * Anything else is counted as unsupported. */
void gl_hid_report(gl_hid_t *h, gl_dev_t *d, uint32_t now, const uint8_t *data, size_t len);
/* Time-based classification (double-press window, long press) and learn timeout. Call every <= 50 ms. */
void gl_hid_tick(gl_hid_t *h, gl_dev_t *d, uint32_t now);
/* Learn: the next distinct usage pressed is bound to `target`. -1 cancels. */
void gl_hid_learn(gl_hid_t *h, int target, uint32_t now);
/* A new link / unbonding: forget what was held. */
void gl_hid_reset(gl_hid_t *h);
/* Pure helper: the usages a report contains (0 for none), see gl_hid_report for the layouts. */
size_t gl_hid_usages(const uint8_t *data, size_t len, uint16_t out[GL_HID_MAX_DOWN]);

#endif
