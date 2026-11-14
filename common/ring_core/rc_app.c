#include "rc_app.h"
#include <string.h>

/* step: offset_ms from the script start; kind 0 = button up, 1 = button down, 2 = swipe up, 3 = swipe down */
typedef struct { uint16_t t; uint8_t kind; } step_t;

static const step_t S_PRESS[] = {{0, 1}, {80, 0}};
static const step_t S_DOUBLE[] = {{0, 1}, {60, 0}, {150, 1}, {210, 0}};
static const step_t S_LONG[] = {{0, 1}, {900, 0}};
static const step_t S_SWIPE_UP[] = {{0, 2}};
static const step_t S_SWIPE_DOWN[] = {{0, 3}};
/* all of them, 1.5 s apart (the long press needs its time) */
static const step_t S_ALL[] = {
    {0, 1}, {80, 0},
    {1500, 1}, {1560, 0}, {1650, 1}, {1710, 0},
    {3500, 1}, {4400, 0},
    {5500, 2}, {6500, 3},
};

static const step_t *script_steps(int s, unsigned *n) {
    switch (s) {
    case RC_SCRIPT_PRESS: *n = sizeof S_PRESS / sizeof *S_PRESS; return S_PRESS;
    case RC_SCRIPT_DOUBLE: *n = sizeof S_DOUBLE / sizeof *S_DOUBLE; return S_DOUBLE;
    case RC_SCRIPT_LONG: *n = sizeof S_LONG / sizeof *S_LONG; return S_LONG;
    case RC_SCRIPT_SWIPE_UP: *n = 1; return S_SWIPE_UP;
    case RC_SCRIPT_SWIPE_DOWN: *n = 1; return S_SWIPE_DOWN;
    case RC_SCRIPT_ALL: *n = sizeof S_ALL / sizeof *S_ALL; return S_ALL;
    default: *n = 0; return NULL;
    }
}

void rc_app_init(rc_app_t *a, const rc_config_t *cfg) {
    memset(a, 0, sizeof *a);
    rc_gesture_init(&a->g, cfg);
    a->script = RC_SCRIPT_NONE;
}

void rc_app_set_config(rc_app_t *a, const rc_config_t *cfg) { a->g.cfg = *cfg; }

static void put(rc_app_t *a, rc_event_t *out, int *n, rc_ev_t k, uint32_t now, uint8_t arg) {
    if (*n >= RC_APP_MAX_OUT) return;
    rc_event_t e = {a->seq++, (uint8_t)k, now, arg};
    out[(*n)++] = e;
}

int rc_app_update(rc_app_t *a, uint32_t now, bool pressed, rc_event_t out[RC_APP_MAX_OUT]) {
    int n = 0;
    bool script_level = false;
    if (a->script_active) {
        unsigned ns;
        const step_t *st = script_steps(a->script, &ns);
        while (a->script_i < ns && (uint32_t)(now - a->script_t0) >= st[a->script_i].t) {
            uint8_t k = st[a->script_i].kind;
            if (k <= 1) a->script_level = k == 1;
            else {
                rc_ev_t ev;
                if (rc_gesture_swipe(&a->g, k == 2, 120, &ev)) put(a, out, &n, ev, now, 120);
            }
            a->script_i++;
        }
        script_level = a->script_level;
        if (a->script_i >= ns && !a->script_level) a->script_active = false;
    }
    rc_ev_t ev[RC_GESTURE_MAX_EVENTS];
    int m = rc_gesture_update(&a->g, now, pressed || script_level, ev);
    for (int i = 0; i < m; i++) put(a, out, &n, ev[i], now, 0);
    return n;
}

bool rc_app_swipe(rc_app_t *a, uint32_t now, bool up, uint8_t speed, rc_event_t *out) {
    rc_ev_t ev;
    if (!rc_gesture_swipe(&a->g, up, speed, &ev)) return false;
    rc_event_t e = {a->seq++, (uint8_t)ev, now, speed};
    *out = e;
    return true;
}

bool rc_app_script_start(rc_app_t *a, int script, uint32_t now) {
    if (a->script_active || script < 0 || script >= RC_SCRIPT_COUNT) return false;
    a->script = script;
    a->script_t0 = now;
    a->script_i = 0;
    a->script_level = false;
    a->script_active = true;
    return true;
}

bool rc_app_script_running(const rc_app_t *a) { return a->script_active; }

bool rc_hid_usage(rc_ev_t ev, uint16_t *usage) {
    switch (ev) {
    case RC_EV_PRESS: *usage = 0x00CD; return true;              /* play/pause */
    case RC_EV_DOUBLE_PRESS: *usage = 0x00B5; return true;       /* next track */
    case RC_EV_LONG_PRESS_START: *usage = 0x00B6; return true;   /* previous track */
    case RC_EV_SWIPE_UP: *usage = 0x00E9; return true;           /* volume up */
    case RC_EV_SWIPE_DOWN: *usage = 0x00EA; return true;         /* volume down */
    default: return false;
    }
}
