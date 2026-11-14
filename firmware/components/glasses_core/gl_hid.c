#include "gl_hid.h"
#include "gl_dev.h"
#include <string.h>

void gl_hid_init(gl_hid_t *h, const rc_config_t *cfg) {
    memset(h, 0, sizeof *h);
    rc_gesture_init(&h->g, cfg);
    h->learn_target = -1;
}

void gl_hid_reset(gl_hid_t *h) {
    h->n_down = 0;
    h->level = false;
}

size_t gl_hid_usages(const uint8_t *data, size_t len, uint16_t out[GL_HID_MAX_DOWN]) {
    size_t n = 0;
    if (len == 8) { /* keyboard boot layout: modifier, reserved, up to 6 key codes */
        for (size_t i = 2; i < 8 && n < GL_HID_MAX_DOWN; i++)
            if (data[i] > 3) out[n++] = (uint16_t)(0x0700u | data[i]); /* 1..3 are rollover/error codes */
    } else if (len == 2) { /* one 16-bit consumer-control usage */
        uint16_t u = (uint16_t)(data[0] | (data[1] << 8));
        if (u && u < 0x0400) out[n++] = (uint16_t)(0x0C00u + u);
    }
    return n;
}

static bool is_down(const gl_hid_t *h, uint16_t u) {
    for (uint8_t i = 0; i < h->n_down; i++) if (h->down[i] == u) return true;
    return false;
}

static const gl_hid_entry_t *lookup(const gl_dev_t *d, uint16_t usage) {
    for (uint8_t i = 0; i < d->hid_n; i++) if (d->hid[i].usage == usage) return &d->hid[i];
    return NULL;
}

static void send(gl_hid_t *h, gl_dev_t *d, uint32_t now, rc_ev_t kind, uint8_t arg) {
    rc_event_t e = {h->seq++, (uint8_t)kind, now, arg};
    gl_dev_ring_event(d, now, &e);
}

static void pump_button(gl_hid_t *h, gl_dev_t *d, uint32_t now) {
    rc_ev_t ev[RC_GESTURE_MAX_EVENTS];
    int n = rc_gesture_update(&h->g, now, h->level, ev);
    for (int i = 0; i < n; i++) send(h, d, now, ev[i], 0);
}

void gl_hid_report(gl_hid_t *h, gl_dev_t *d, uint32_t now, const uint8_t *data, size_t len) {
    uint16_t cur[GL_HID_MAX_DOWN];
    size_t n = gl_hid_usages(data, len, cur);
    if (len != 8 && len != 2) { h->unsupported++; return; }
    /* usages that just went down: learn them, or act on swipes / feed the button */
    for (size_t i = 0; i < n; i++) {
        if (is_down(h, cur[i])) continue;
        if (h->learn_target >= 0) {
            gl_dev_hid_learned(d, now, cur[i], (uint8_t)h->learn_target);
            h->learn_target = -1;
            continue; /* the learning press itself does nothing */
        }
        const gl_hid_entry_t *e = lookup(d, cur[i]);
        if (!e) continue;
        if (e->target == GL_HID_SWIPE_UP) send(h, d, now, RC_EV_SWIPE_UP, 100);
        else if (e->target == GL_HID_SWIPE_DOWN) send(h, d, now, RC_EV_SWIPE_DOWN, 100);
    }
    h->n_down = (uint8_t)n;
    memcpy(h->down, cur, n * sizeof cur[0]);
    bool level = false;
    for (uint8_t i = 0; i < h->n_down; i++) {
        const gl_hid_entry_t *e = lookup(d, h->down[i]);
        if (e && e->target == GL_HID_BUTTON) level = true;
    }
    h->level = level;
    pump_button(h, d, now);
}

void gl_hid_tick(gl_hid_t *h, gl_dev_t *d, uint32_t now) {
    pump_button(h, d, now);
    if (h->learn_target >= 0 && (int32_t)(now - h->learn_until) >= 0) {
        h->learn_target = -1;
        gl_dev_hid_learn_failed(d, now, GL_RR_TIMEOUT);
    }
}

void gl_hid_learn(gl_hid_t *h, int target, uint32_t now) {
    if (target < 0 || target > GL_HID_SWIPE_DOWN) { h->learn_target = -1; return; }
    h->learn_target = (int8_t)target;
    h->learn_until = now + GL_HID_LEARN_MS;
}
