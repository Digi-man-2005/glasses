/* Ring application logic (portable): turns the button level (and scripted test input) into numbered
 * ring event packets, and maps events to HID consumer-control usages for the standard HID profile.
 * The BLE/GPIO glue lives in firmware/ring/. */
#ifndef RC_APP_H
#define RC_APP_H
#include "rc_gesture.h"

#define RC_APP_MAX_OUT 8

/* scripted gestures for automated tests (the same recogniser path as a real button) */
typedef enum { RC_SCRIPT_NONE = -1, RC_SCRIPT_PRESS = 0, RC_SCRIPT_DOUBLE, RC_SCRIPT_LONG, RC_SCRIPT_SWIPE_UP, RC_SCRIPT_SWIPE_DOWN, RC_SCRIPT_ALL, RC_SCRIPT_COUNT } rc_script_t;

typedef struct {
    rc_gesture_t g;
    uint8_t seq;
    int script;
    uint32_t script_t0;
    uint16_t script_i;     /* next step of the running script */
    bool script_level;
    bool script_active;
} rc_app_t;

void rc_app_init(rc_app_t *a, const rc_config_t *cfg);
/* A valid new config from the Config characteristic (applies immediately). */
void rc_app_set_config(rc_app_t *a, const rc_config_t *cfg);
/* Call at >= 100 Hz. Returns packets (events with seq/ts filled in) in order. */
int rc_app_update(rc_app_t *a, uint32_t now_ms, bool button_pressed, rc_event_t out[RC_APP_MAX_OUT]);
/* A swipe from the touch sensor; false when below the configured speed floor. */
bool rc_app_swipe(rc_app_t *a, uint32_t now_ms, bool up, uint8_t speed, rc_event_t *out);
/* Start a scripted gesture; ignored while one runs. */
bool rc_app_script_start(rc_app_t *a, int script, uint32_t now_ms);
bool rc_app_script_running(const rc_app_t *a);

/* HID consumer-control usage for a ring event (play/pause, next, previous, volume +/-); false = none. */
bool rc_hid_usage(rc_ev_t ev, uint16_t *usage);

#endif
