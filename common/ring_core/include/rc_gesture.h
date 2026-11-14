/* Button gesture recogniser for the ring (and for any HID device that only reports edges).
 * Mirrors glasses_proto::ring::Gesture byte for byte (shared vectors). Pure: feed raw level + time. */
#ifndef RC_GESTURE_H
#define RC_GESTURE_H
#include "rc_proto.h"

#define RC_GESTURE_MAX_EVENTS 4

typedef struct {
    rc_config_t cfg;
    uint8_t state;
    uint32_t t;
    bool level; /* debounced */
    bool raw;
    uint32_t raw_t;
} rc_gesture_t;

void rc_gesture_init(rc_gesture_t *g, const rc_config_t *cfg);
/* Call at >= 100 Hz with the raw button level. Writes events in order to `out`, returns how many. */
int rc_gesture_update(rc_gesture_t *g, uint32_t now_ms, bool pressed, rc_ev_t out[RC_GESTURE_MAX_EVENTS]);
/* A swipe reported by the ring's touch sensor. Returns false when below swipe_min_speed. */
bool rc_gesture_swipe(const rc_gesture_t *g, bool up, uint8_t speed, rc_ev_t *out);

#endif
