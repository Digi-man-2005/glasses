#include "rc_gesture.h"
#include <string.h>

enum { S_IDLE, S_DOWN, S_LONG_HELD, S_WAIT2, S_DOWN2 };

void rc_gesture_init(rc_gesture_t *g, const rc_config_t *cfg) {
    memset(g, 0, sizeof *g);
    g->cfg = *cfg;
}

int rc_gesture_update(rc_gesture_t *g, uint32_t now, bool pressed, rc_ev_t out[RC_GESTURE_MAX_EVENTS]) {
    int n = 0;
    if (pressed != g->raw) { g->raw = pressed; g->raw_t = now; }
    if (g->raw != g->level && (uint32_t)(now - g->raw_t) >= g->cfg.debounce_ms) {
        g->level = g->raw;
        if (g->level) {
            out[n++] = RC_EV_PRESS_DOWN;
        } else {
            out[n++] = RC_EV_PRESS_UP;
            if (g->state == S_LONG_HELD) out[n++] = RC_EV_LONG_PRESS_RELEASE;
        }
    }
    bool down = g->level;
    uint32_t long_ms = g->cfg.long_ms, dbl = g->cfg.double_ms;
    switch (g->state) {
    case S_IDLE:
        if (down) { g->state = S_DOWN; g->t = now; }
        break;
    case S_DOWN:
        if (!down) { g->state = S_WAIT2; g->t = now; }
        else if ((uint32_t)(now - g->t) >= long_ms) { g->state = S_LONG_HELD; out[n++] = RC_EV_LONG_PRESS_START; }
        break;
    case S_LONG_HELD:
        if (!down) g->state = S_IDLE;
        break;
    case S_WAIT2:
        if (down) { g->state = S_DOWN2; g->t = now; }
        else if ((uint32_t)(now - g->t) >= dbl) { g->state = S_IDLE; out[n++] = RC_EV_PRESS; }
        break;
    case S_DOWN2:
        if (!down) { g->state = S_IDLE; out[n++] = RC_EV_DOUBLE_PRESS; }
        else if ((uint32_t)(now - g->t) >= long_ms) { g->state = S_LONG_HELD; out[n++] = RC_EV_LONG_PRESS_START; }
        break;
    }
    return n;
}

bool rc_gesture_swipe(const rc_gesture_t *g, bool up, uint8_t speed, rc_ev_t *out) {
    if (speed < g->cfg.swipe_min_speed) return false;
    *out = up ? RC_EV_SWIPE_UP : RC_EV_SWIPE_DOWN;
    return true;
}
