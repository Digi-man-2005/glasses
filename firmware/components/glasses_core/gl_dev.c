#include "gl_dev.h"
#include <stdio.h>
#include <string.h>

static const uint16_t DIM_STEPS[4] = {0, 333, 666, 1000};
#define BRIGHTNESS_STEP 100
#define MIN_CAP 200

static void w16(uint8_t **p, uint16_t v) { *(*p)++ = (uint8_t)v; *(*p)++ = (uint8_t)(v >> 8); }
static void w32(uint8_t **p, uint32_t v) { w16(p, (uint16_t)v); w16(p, (uint16_t)(v >> 16)); }
static void wstr(uint8_t **p, const char *s) {
    size_t n = strlen(s);
    if (n > 255) n = 255;
    *(*p)++ = (uint8_t)n;
    memcpy(*p, s, n);
    *p += n;
}
static uint16_t r16(const uint8_t *p) { return (uint16_t)(p[0] | (p[1] << 8)); }

uint16_t gl_dev_applied_brightness(const gl_dev_t *d) { return d->brightness_req < d->cap_permille ? d->brightness_req : d->cap_permille; }

static void push_brightness(gl_dev_t *d) { d->drv.panel.set_brightness(d->drv.panel.ctx, gl_dev_applied_brightness(d)); }

static void push_dimming(gl_dev_t *d) {
    d->drv.dimming.set_level(d->drv.dimming.ctx, gl_calib_dim_output(&d->ram_calib, d->dimming));
}

static void mark_dirty(gl_dev_t *d) {
    d->settings_dirty = true;
    d->settings_dirty_at = d->last_now; /* every change restarts the coalescing window */
}

static void settings_of(const gl_dev_t *d, gl_settings_t *s) {
    gl_settings_defaults(s);
    s->dimming = d->persisted_dimming;
    s->mapping_n = GL_RING_KINDS;
    memcpy(s->mapping, d->mapping, GL_RING_KINDS);
    s->bond_present = d->ring.bond.present;
    s->bond_addr_type = d->ring.bond.addr_type;
    memcpy(s->bond_addr, d->ring.bond.addr, 6);
    memcpy(s->bond_name, d->ring.bond.name, sizeof s->bond_name);
    s->hid_n = d->hid_n;
    memcpy(s->hid, d->hid, sizeof s->hid);
}

int gl_dev_flush(gl_dev_t *d) {
    if (!d->settings_dirty) return 0;
    if (!d->drv.store.save_settings) { d->settings_dirty = false; return 0; }
    gl_settings_t s;
    settings_of(d, &s);
    if (d->drv.store.save_settings(d->drv.store.ctx, &s) != 0) {
        d->save_retry_at = d->last_now + GL_SETTINGS_RETRY_MS;
        d->store_fault = true;
        d->fault_reported = false;
        return -1;
    }
    d->settings_dirty = false;
    return 0;
}

static void set_dimming(gl_dev_t *d, uint16_t v) {
    d->dimming = v > 1000 ? 1000 : v;
    if (d->mode == GL_MODE_GAME) {
        d->persisted_dimming = d->dimming; /* standalone remembers GAME-mode dimming only */
        mark_dirty(d);
    }
    push_dimming(d);
}

void gl_dev_init(gl_dev_t *d, const gl_drivers_t *drv, gl_emit_fn emit, void *emit_ctx, uint32_t now_ms) {
    memset(d, 0, sizeof *d);
    d->drv = *drv;
    d->emit = emit;
    d->emit_ctx = emit_ctx;
    strcpy(d->serial, "GL-UNSET");
    strcpy(d->panel_type, "STUB");
    d->fw[1] = 1;
    d->panel_w = 1920;
    d->panel_h = 1080;
    d->caps = 0x7F;
    d->mode = GL_MODE_GAME; /* STANDALONE default */
    d->brightness_req = 800;
    d->imu_rate = GL_IMU_RATE_DEFAULT;
    d->panel_on = true;
    d->temp_x10 = 300;
    d->video_detected = 1;
    d->cap_permille = 1000;
    d->thermal_limit_x10 = 450;
    d->thermal_hysteresis_x10 = 30;
    d->thermal_step_ms = 5000;
    d->start_ms = now_ms;
    /* press = cycle dimming, double = toggle 2D/SBS, long = sleep/wake, swipe up/down = brightness +/-,
     * long release / press down / press up unbound */
    static const uint8_t def_map[GL_RING_KINDS] = {GL_ACT_CYCLE_DIMMING, GL_ACT_TOGGLE_VIDEO, GL_ACT_SLEEP_WAKE, GL_ACT_BRIGHTNESS_UP, GL_ACT_BRIGHTNESS_DOWN, GL_ACT_NONE, GL_ACT_NONE, GL_ACT_NONE};
    memcpy(d->mapping, def_map, sizeof def_map);
    gl_calib_defaults(&d->ram_calib);
    int cr = d->drv.store.load_calib ? d->drv.store.load_calib(d->drv.store.ctx, &d->flash_calib) : -1;
    if (cr == 0) d->ram_calib = d->flash_calib;
    else {
        gl_calib_defaults(&d->flash_calib);
        if (cr == -4) d->store_fault = true; /* stored calibration unusable: defaults, reported once */
    }
    gl_settings_t st;
    if (d->drv.store.load_settings) {
        int r = d->drv.store.load_settings(d->drv.store.ctx, &st);
        if (r == 0) {
            d->persisted_dimming = st.dimming;
            d->hid_n = st.hid_n;
            memcpy(d->hid, st.hid, sizeof d->hid);
            for (uint8_t k = 0; k < GL_RING_KINDS && k < st.mapping_n; k++)
                if (st.mapping[k] <= GL_ACT_SLEEP_WAKE) d->mapping[k] = st.mapping[k]; /* invalid entries keep the default */
        } else if (r == -4) {
            d->store_fault = true; /* data was there but unusable: defaults applied, reported once */
        }
    }
    gl_ringlink_init(&d->ring);
    {
        rc_config_t rcfg; rc_config_defaults(&rcfg);
        gl_hid_init(&d->hid_in, &rcfg);
    }
    if (d->drv.store.load_settings) {
        gl_settings_t bs;
        if (d->drv.store.load_settings(d->drv.store.ctx, &bs) == 0 && bs.bond_present) {
            gl_bond_t b = {true, bs.bond_addr_type, {0}, {0}};
            memcpy(b.addr, bs.bond_addr, 6);
            memcpy(b.name, bs.bond_name, sizeof bs.bond_name);
            gl_ringlink_set_bond(&d->ring, &b);
        }
    }
    d->dimming = d->persisted_dimming;
    push_dimming(d);
    push_brightness(d);
}

/* Lease expiry is decided at the moment an event or request arrives, not only at the next tick, so
 * an event right after expiry is acted on locally (never forwarded to a host that has gone). */
static void release_host(gl_dev_t *d);
static void check_lease(gl_dev_t *d, uint32_t now) {
    if (d->host_owned && (int32_t)(now - d->lease_expires) >= 0) release_host(d);
}

void gl_dev_host_lost(gl_dev_t *d, uint32_t now) {
    d->last_now = now;
    release_host(d); /* USB unplug / suspend: STANDALONE immediately, no waiting for the lease */
}

uint32_t gl_dev_start(gl_dev_t *d, uint32_t (*now_ms)(void *), void *now_ctx) {
    uint32_t t0 = now_ms(now_ctx);
    push_dimming(d);                     /* dimming first: the panel is still dark */
    push_brightness(d);
    d->drv.panel.set_power(d->drv.panel.ctx, true);
    d->panel_on = true;
    d->drv.bridge.set_video_format(d->drv.bridge.ctx, GL_VF_AUTO);
    d->video_setting = GL_VF_AUTO;
    uint32_t t1 = now_ms(now_ctx);
    d->boot_ready_ms = t1;
    return t1 - t0;
}

static void release_host(gl_dev_t *d) {
    bool was = d->host_owned;
    d->host_owned = false;
    d->lease_ms = 0;
    if (!was) return;
    /* back to STANDALONE: GAME defaults, remembered dimming, auto video */
    d->mode = GL_MODE_GAME;
    d->dimming = d->persisted_dimming;
    d->video_setting = GL_VF_AUTO;
    d->drv.bridge.set_video_format(d->drv.bridge.ctx, GL_VF_AUTO);
    if (d->imu_enabled) d->drv.imu.enable(d->drv.imu.ctx, false, 0);
    d->imu_enabled = false;
    if (!d->thermal_shutdown) {
        d->panel_on = true;
        d->drv.panel.set_power(d->drv.panel.ctx, true);
    }
    push_dimming(d);
}

static uint8_t effective_format(const gl_dev_t *d) { return d->video_setting == GL_VF_AUTO ? d->video_detected : d->video_setting; }

static void apply_local(gl_dev_t *d, uint8_t action) {
    switch (action) {
    case GL_ACT_CYCLE_DIMMING: {
        uint16_t next = DIM_STEPS[0];
        for (int i = 0; i < 4; i++) if (DIM_STEPS[i] > d->dimming) { next = DIM_STEPS[i]; break; }
        set_dimming(d, next);
        break;
    }
    case GL_ACT_TOGGLE_VIDEO:
        d->video_setting = effective_format(d) == 2 ? GL_VF_2D : GL_VF_SBS;
        d->drv.bridge.set_video_format(d->drv.bridge.ctx, d->video_setting);
        break;
    case GL_ACT_BRIGHTNESS_UP:
    case GL_ACT_BRIGHTNESS_DOWN: {
        int v = (int)d->brightness_req + (action == GL_ACT_BRIGHTNESS_UP ? BRIGHTNESS_STEP : -BRIGHTNESS_STEP);
        d->brightness_req = (uint16_t)(v < 0 ? 0 : v > 1000 ? 1000 : v);
        push_brightness(d);
        break;
    }
    case GL_ACT_SLEEP_WAKE:
        if (d->thermal_shutdown) break; /* too hot: the panel stays off whatever the user asks */
        d->panel_on = !d->panel_on;
        d->drv.panel.set_power(d->drv.panel.ctx, d->panel_on);
        break;
    default: break;
    }
}

void gl_dev_ring_input(gl_dev_t *d, uint32_t now, uint8_t kind) {
    d->last_now = now;
    check_lease(d, now);
    if (kind >= GL_RING_KINDS) return;
    if (d->host_owned) { /* HOSTED: forward, never act */
        uint8_t p[5], *q = p;
        *q++ = kind;
        w32(&q, now);
        d->emit(d->emit_ctx, GL_EV_RING, p, sizeof p);
        return;
    }
    apply_local(d, d->mapping[kind]);
}

/* The immediate-press rule: a single-press binding fires on PRESS_DOWN only when nothing is bound to
 * double press or long press (those need classification and would otherwise also fire). */
static bool tap_is_immediate(const gl_dev_t *d) {
    return d->mapping[GL_RING_TAP] != GL_ACT_NONE && d->mapping[GL_RING_DOUBLE] == GL_ACT_NONE && d->mapping[GL_RING_LONG] == GL_ACT_NONE;
}

int gl_dev_set_mapping(gl_dev_t *d, uint8_t kind, uint8_t action) {
    if (kind >= GL_RING_KINDS || action > GL_ACT_SLEEP_WAKE) return -1;
    d->mapping[kind] = action;
    mark_dirty(d); /* flash-backed, written after the coalescing window */
    return 0;
}

void gl_dev_ring_link_reset(gl_dev_t *d) { memset(&d->ring_seq, 0, sizeof d->ring_seq); }

void gl_dev_ring_event(gl_dev_t *d, uint32_t now, const rc_event_t *ev) {
    d->last_now = now;
    check_lease(d, now);
    if (ev->kind >= RC_EV_COUNT) return;
    if (rc_seq_accept(&d->ring_seq, ev->seq) == RC_SEQ_DUPLICATE) return; /* replayed after a reconnect: never handled twice */
    uint8_t g = rc_to_glasses_kind((rc_ev_t)ev->kind);
    if (d->host_owned) { /* HOSTED: forward every kind, the host's mapping decides (it applies the same rule) */
        gl_dev_ring_input(d, now, g);
        return;
    }
    switch (ev->kind) {
    case RC_EV_PRESS_DOWN:
        if (tap_is_immediate(d)) {
            d->tap_fired_on_down = true;
            d->tap_fired_at = now;
            apply_local(d, d->mapping[GL_RING_TAP]);
        }
        apply_local(d, d->mapping[GL_RING_DOWN]);
        break;
    case RC_EV_PRESS:
        if (d->tap_fired_on_down) { d->tap_fired_on_down = false; break; } /* already ran on PRESS_DOWN */
        apply_local(d, d->mapping[GL_RING_TAP]);
        break;
    case RC_EV_DOUBLE_PRESS:
    case RC_EV_LONG_PRESS_START:
        d->tap_fired_on_down = false; /* the classification replaced the single press */
        apply_local(d, d->mapping[g]);
        break;
    default:
        apply_local(d, d->mapping[g]);
        break;
    }
}

/* ---- ring link: events, feedback, hooks ---- */
enum { FB_NONE = 0, FB_OPEN, FB_OK, FB_FAIL, FB_FORGET };
/* steps alternate dip / gap, in ms; 0 ends the pattern. Multiples of 100 ms (the housekeeping tick is 50 ms). */
static const uint16_t FB_STEPS[][8] = {
    [FB_OPEN] = {200, 0},
    [FB_OK] = {100, 100, 100, 0},
    [FB_FAIL] = {100, 100, 100, 100, 100, 0},
    [FB_FORGET] = {400, 0},
};

static void fb_start(gl_dev_t *d, uint8_t pattern, uint32_t now) {
    if (d->host_owned) return; /* hosted: the host shows a notice, the picture is not interrupted */
    d->fb_pattern = pattern;
    d->fb_step = 0;
    d->drv.panel.set_brightness(d->drv.panel.ctx, 40); /* dip */
    d->fb_next = now + FB_STEPS[pattern][0];
}

static void fb_tick(gl_dev_t *d, uint32_t now) {
    if (d->fb_pattern == FB_NONE || (int32_t)(now - d->fb_next) < 0) return;
    const uint16_t *st = FB_STEPS[d->fb_pattern];
    d->fb_step++;
    if (st[d->fb_step] == 0 || d->fb_step >= 7) { /* done: back to the normal brightness */
        d->fb_pattern = FB_NONE;
        push_brightness(d);
        return;
    }
    if (d->fb_step & 1) push_brightness(d); /* gap */
    else d->drv.panel.set_brightness(d->drv.panel.ctx, 40);
    d->fb_next = now + st[d->fb_step];
}

static void emit_ring_status(gl_dev_t *d, const gl_ringstatus_t *s) {
    uint8_t p[8 + GL_RING_NAME_MAX + 1], *q = p;
    *q++ = s->state;
    *q++ = s->battery;
    *q++ = s->reason;
    *q++ = s->window_s;
    wstr(&q, s->name);
    d->emit(d->emit_ctx, GL_EV_RING_STATUS, p, (size_t)(q - p));
}

/* Deliver what the link manager decided: persist a changed bond, tell the host, give STANDALONE feedback. */
static void ring_notices(gl_dev_t *d, uint32_t now) {
    d->ring_connected = d->ring.connected;
    if (d->ring.bond_dirty) { d->ring.bond_dirty = false; mark_dirty(d); }
    gl_ringstatus_t n;
    while (gl_ringlink_take_notice(&d->ring, &n)) {
        emit_ring_status(d, &n);
        fb_start(d, n.state == GL_RS_PAIRED ? FB_OK : n.state == GL_RS_FORGOTTEN ? FB_FORGET : FB_FAIL, now);
    }
}

bool gl_dev_ring_may_bond(gl_dev_t *d, uint32_t now) { return gl_ringlink_may_bond(&d->ring, now); }
void gl_dev_ring_connecting(gl_dev_t *d, uint32_t now) { d->last_now = now; gl_ringlink_connecting(&d->ring); ring_notices(d, now); }
void gl_dev_ring_connected(gl_dev_t *d, uint32_t now) {
    d->last_now = now;
    gl_ringlink_connected(&d->ring);
    gl_dev_ring_link_reset(d); /* a new link starts a new event sequence */
    ring_notices(d, now);
}
void gl_dev_ring_disconnected(gl_dev_t *d, uint32_t now) { d->last_now = now; gl_ringlink_disconnected(&d->ring); d->tap_fired_on_down = false; ring_notices(d, now); }
bool gl_dev_ring_bonded(gl_dev_t *d, uint32_t now, uint8_t addr_type, const uint8_t addr[6], const char *name) {
    d->last_now = now;
    bool ok = gl_ringlink_bonded(&d->ring, now, addr_type, addr, name);
    if (ok) gl_dev_ring_link_reset(d);
    ring_notices(d, now);
    return ok;
}
void gl_dev_ring_pair_failed(gl_dev_t *d, uint32_t now, uint8_t reason) { d->last_now = now; gl_ringlink_pair_failed(&d->ring, reason); ring_notices(d, now); }
void gl_dev_ring_incompatible(gl_dev_t *d, uint32_t now) { d->last_now = now; gl_ringlink_incompatible(&d->ring); ring_notices(d, now); }
void gl_dev_ring_battery(gl_dev_t *d, uint8_t percent) { gl_ringlink_battery(&d->ring, percent); }
void gl_dev_ring_open_window(gl_dev_t *d, uint32_t now) {
    d->last_now = now;
    gl_ringlink_open_window(&d->ring, now);
    gl_ringstatus_t s;
    gl_ringlink_status(&d->ring, now, &s);
    emit_ring_status(d, &s);
    fb_start(d, FB_OPEN, now);
}
void gl_dev_ring_forget(gl_dev_t *d, uint32_t now) {
    d->last_now = now;
    gl_ringlink_forget(&d->ring, now);
    d->ring_connected = false;
    gl_dev_ring_link_reset(d);
    gl_hid_reset(&d->hid_in);
    ring_notices(d, now);
}

/* ---- HID fallback glue ---- */
void gl_dev_hid_report(gl_dev_t *d, uint32_t now, const uint8_t *data, size_t len) {
    d->last_now = now;
    gl_hid_report(&d->hid_in, d, now, data, len);
}

void gl_dev_hid_learn(gl_dev_t *d, uint32_t now, int target) {
    d->last_now = now;
    gl_hid_learn(&d->hid_in, target, now);
}

static const char *HID_TARGET_NAMES[] = {"button", "swipe up", "swipe down"};

void gl_dev_hid_learned(gl_dev_t *d, uint32_t now, uint16_t usage, uint8_t target) {
    int slot = -1;
    for (uint8_t i = 0; i < d->hid_n; i++) if (d->hid[i].usage == usage) slot = i; /* rebinding replaces */
    if (slot < 0) {
        if (d->hid_n >= GL_HID_MAP_MAX) { gl_dev_hid_learn_failed(d, now, GL_RR_TABLE_FULL); return; }
        slot = d->hid_n++;
    }
    d->hid[slot].usage = usage;
    d->hid[slot].target = target;
    mark_dirty(d);
    gl_ringstatus_t s;
    memset(&s, 0, sizeof s);
    s.state = GL_RS_HID_LEARNED;
    s.battery = d->ring.battery;
    snprintf(s.name, sizeof s.name, "%04X>%s", usage, target < 3 ? HID_TARGET_NAMES[target] : "?");
    s.name[GL_RING_NAME_MAX] = 0;
    emit_ring_status(d, &s);
    fb_start(d, FB_OK, now);
}

void gl_dev_hid_learn_failed(gl_dev_t *d, uint32_t now, uint8_t reason) {
    gl_ringstatus_t s;
    memset(&s, 0, sizeof s);
    s.state = GL_RS_HID_LEARN_FAILED;
    s.reason = reason;
    s.battery = d->ring.battery;
    emit_ring_status(d, &s);
    fb_start(d, FB_FAIL, now);
}

void gl_dev_hid_clear(gl_dev_t *d) {
    d->hid_n = 0;
    memset(d->hid, 0, sizeof d->hid);
    gl_hid_reset(&d->hid_in);
    mark_dirty(d);
}

void gl_dev_button_level(gl_dev_t *d, uint32_t now, bool down) {
    d->last_now = now;
    if (down && !d->btn_down) {
        d->btn_down = true;
        d->btn_down_at = now;
        d->hold_forget_fired = false;
    } else if (down && d->btn_down && !d->hold_forget_fired && now - d->btn_down_at >= GL_HOLD_FORGET_MS) {
        d->hold_forget_fired = true;
        d->long_pending = false;
        gl_dev_ring_forget(d, now);
    } else if (!down && d->btn_down) {
        uint32_t held = now - d->btn_down_at;
        d->btn_down = false;
        if (!d->hold_forget_fired && held >= GL_HOLD_PAIR_MS) {
            d->long_pending = false;
            gl_dev_ring_open_window(d, now);
        } else if (d->long_pending) {
            d->long_pending = false;
            if (!d->host_owned) gl_dev_ring_input(d, now, GL_RING_LONG); /* a long press acts on release */
        }
    }
}

void gl_dev_button_input(gl_dev_t *d, uint32_t now, uint8_t action) {
    d->last_now = now;
    check_lease(d, now);
    if (d->host_owned) {
        uint8_t p[5], *q = p;
        *q++ = action;
        w32(&q, now);
        d->emit(d->emit_ctx, GL_EV_BUTTON, p, sizeof p);
        return;
    }
    switch (action) {
    case GL_BTN_CLICK: gl_dev_ring_input(d, now, GL_RING_TAP); break;
    case GL_BTN_DOUBLE: gl_dev_ring_input(d, now, GL_RING_DOUBLE); break;
    case GL_BTN_LONG: d->long_pending = true; break; /* runs on release (gl_dev_button_level), unless it becomes a pairing hold */
    default: break;
    }
}

void gl_dev_video_changed(gl_dev_t *d, uint8_t detected, uint16_t w, uint16_t h, uint16_t hz) {
    d->video_detected = detected;
    uint8_t p[7], *q = p;
    *q++ = detected;
    w16(&q, w); w16(&q, h); w16(&q, hz);
    d->emit(d->emit_ctx, GL_EV_VIDEO_FORMAT, p, sizeof p);
}

void gl_dev_tick(gl_dev_t *d, uint32_t now) {
    d->last_now = now;
    if (d->settings_dirty && (int32_t)(now - d->settings_dirty_at) >= (int32_t)GL_SETTINGS_COALESCE_MS && (int32_t)(now - d->save_retry_at) >= 0) gl_dev_flush(d);
    if (d->store_fault && !d->fault_reported) {
        uint8_t fp[6], *fq = fp;
        w16(&fq, 5); /* FAULT code 5: flash */
        w32(&fq, 0);
        d->fault_reported = true;
        d->emit(d->emit_ctx, GL_EV_FAULT, fp, sizeof fp);
    }
    check_lease(d, now);
    gl_ringlink_tick(&d->ring, now);
    gl_hid_tick(&d->hid_in, d, now);
    ring_notices(d, now);
    fb_tick(d, now);
    if (d->drv.temp.read_temp_x10) {
        int16_t t;
        if (d->drv.temp.read_temp_x10(d->drv.temp.ctx, &t) == 0) d->temp_x10 = t;
    }
    bool valid = d->temp_x10 != GL_TEMP_UNAVAILABLE;
    bool over = valid && d->temp_x10 > d->thermal_limit_x10;
    bool due = !d->thermal_stepped || (now - d->last_thermal_step) >= d->thermal_step_ms;
    uint8_t p[5], *q = p;
    /* hard stop: far over the limit the panel goes off, and stays off until it has really cooled */
    if (!d->thermal_shutdown && valid && d->temp_x10 > d->thermal_limit_x10 + GL_THERMAL_SHUTDOWN_DELTA_X10) {
        d->thermal_shutdown = true;
        d->thermal_recovering = false;
        d->cap_permille = MIN_CAP;
        d->panel_on = false;
        d->drv.panel.set_power(d->drv.panel.ctx, false);
        w16(&q, (uint16_t)d->temp_x10);
        *q++ = GL_TH_SHUTDOWN;
        w16(&q, d->cap_permille);
        d->emit(d->emit_ctx, GL_EV_THERMAL, p, sizeof p);
        return;
    }
    if (d->thermal_shutdown) {
        if (valid && d->temp_x10 <= d->thermal_limit_x10 - GL_THERMAL_RESUME_DELTA_X10) {
            d->thermal_shutdown = false;
            d->thermal_recovering = true; /* never straight back to full brightness */
            d->thermal_stepped = true;
            d->last_thermal_step = now;
            d->cap_permille = MIN_CAP;
            d->panel_on = true;
            d->drv.panel.set_power(d->drv.panel.ctx, true);
            push_brightness(d);
            w16(&q, (uint16_t)d->temp_x10);
            *q++ = GL_TH_CRITICAL;
            w16(&q, d->cap_permille);
            d->emit(d->emit_ctx, GL_EV_THERMAL, p, sizeof p);
        }
        return;
    }
    if (d->thermal_recovering && !over && d->temp_x10 <= d->thermal_limit_x10 - d->thermal_hysteresis_x10) {
        if (!due) return;
        int c = (int)d->cap_permille + BRIGHTNESS_STEP;
        d->cap_permille = (uint16_t)(c > 1000 ? 1000 : c);
        d->last_thermal_step = now;
        push_brightness(d);
        w16(&q, (uint16_t)d->temp_x10);
        if (d->cap_permille >= 1000) { *q++ = GL_TH_CLEAR; d->thermal_recovering = false; d->thermal_stepped = false; }
        else *q++ = d->cap_permille <= 300 ? GL_TH_CRITICAL : GL_TH_REDUCED;
        w16(&q, d->cap_permille);
        d->emit(d->emit_ctx, GL_EV_THERMAL, p, sizeof p);
        return;
    }
    if (d->thermal_recovering && over) d->thermal_recovering = false; /* heating up again: the normal rules apply */
    if (over && due && d->cap_permille > MIN_CAP) {
        int c = (int)d->cap_permille - BRIGHTNESS_STEP;
        d->cap_permille = (uint16_t)(c < MIN_CAP ? MIN_CAP : c);
        d->last_thermal_step = now;
        d->thermal_stepped = true;
        push_brightness(d);
        w16(&q, (uint16_t)d->temp_x10);
        *q++ = d->cap_permille <= 300 ? GL_TH_CRITICAL : GL_TH_REDUCED;
        w16(&q, d->cap_permille);
        d->emit(d->emit_ctx, GL_EV_THERMAL, p, sizeof p);
    } else if (!over && d->cap_permille < 1000 && d->temp_x10 <= d->thermal_limit_x10 - d->thermal_hysteresis_x10) {
        d->cap_permille = 1000;
        d->thermal_stepped = false;
        push_brightness(d);
        w16(&q, (uint16_t)d->temp_x10);
        *q++ = GL_TH_CLEAR;
        w16(&q, 1000);
        d->emit(d->emit_ctx, GL_EV_THERMAL, p, sizeof p);
    }
}

static size_t enc_info(const gl_dev_t *d, uint32_t now, uint8_t *o) {
    uint8_t *p = o;
    *p++ = GL_PROTO_VERSION;
    *p++ = d->fw[0]; *p++ = d->fw[1]; *p++ = d->fw[2];
    wstr(&p, d->serial);
    *p++ = d->hw_revision;
    wstr(&p, d->panel_type);
    w16(&p, d->panel_w); w16(&p, d->panel_h);
    w32(&p, d->caps);
    *p++ = d->mode;
    w16(&p, gl_dev_applied_brightness(d));
    w16(&p, d->dimming);
    *p++ = d->panel_on;
    *p++ = d->imu_enabled;
    w16(&p, (uint16_t)d->temp_x10);
    *p++ = d->video_setting;
    *p++ = d->video_detected;
    *p++ = d->host_owned;
    *p++ = d->ring_connected;
    w32(&p, d->rx_bad_frames);
    w32(&p, now - d->start_ms);
    *p++ = d->reset_reason;
    return (size_t)(p - o);
}

void gl_dev_handle(gl_dev_t *d, uint32_t now, const gl_frame_t *req, uint8_t *resp, size_t *resp_len) {
    d->last_now = now;
    if (req->msg != GL_MSG_HOST_CLAIM) check_lease(d, now); /* an expired lease is not renewed by a late PING */
    uint8_t *p = resp + 1;
    uint8_t st = GL_ST_OK;
    const uint8_t *a = req->payload;
    size_t n = req->len;
#define LEN(k) do { if (n != (k)) { st = GL_ST_BAD_LENGTH; goto done; } } while (0)
    switch (req->msg) {
    case GL_MSG_GET_INFO: LEN(0); p += enc_info(d, now, p); break;
    case GL_MSG_PING:
        LEN(4);
        if (d->host_owned && d->lease_ms) d->lease_expires = now + d->lease_ms;
        memcpy(p, a, 4); p += 4;
        w32(&p, now - d->start_ms);
        break;
    case GL_MSG_SET_MODE:
        LEN(1);
        if (a[0] > GL_MODE_GAME) { st = GL_ST_BAD_ARG; break; }
        d->mode = a[0];
        break;
    case GL_MSG_SET_BRIGHTNESS:
        LEN(2);
        if (r16(a) > 1000) { st = GL_ST_BAD_ARG; break; }
        d->brightness_req = r16(a);
        push_brightness(d);
        w16(&p, gl_dev_applied_brightness(d));
        break;
    case GL_MSG_SET_DIMMING:
        LEN(2);
        if (r16(a) > 1000) { st = GL_ST_BAD_ARG; break; }
        set_dimming(d, r16(a));
        w16(&p, d->dimming);
        break;
    case GL_MSG_SET_PANEL_POWER:
        LEN(1);
        if (d->thermal_shutdown && a[0]) { st = GL_ST_THERMAL; break; }
        d->panel_on = a[0] != 0;
        if (d->drv.panel.set_power(d->drv.panel.ctx, d->panel_on) != 0) st = GL_ST_HW;
        break;
    case GL_MSG_SET_VIDEO_FORMAT:
        LEN(1);
        if (a[0] > GL_VF_SBS) { st = GL_ST_BAD_ARG; break; }
        d->video_setting = a[0];
        if (d->drv.bridge.set_video_format(d->drv.bridge.ctx, a[0]) != 0) st = GL_ST_HW;
        break;
    case GL_MSG_SET_REFRESH_HINT:
        LEN(2);
        *p++ = (r16(a) > 0 && r16(a) <= 120 && d->drv.bridge.set_refresh_hint(d->drv.bridge.ctx, r16(a)) == 0) ? 1 : 0;
        break;
    case GL_MSG_SET_EYE_OFFSETS: {
        LEN(8);
        gl_calib_t t = d->ram_calib;
        t.left_x = (int16_t)r16(a); t.left_y = (int16_t)r16(a + 2);
        t.right_x = (int16_t)r16(a + 4); t.right_y = (int16_t)r16(a + 6);
        if (!gl_calib_validate(&t)) { st = GL_ST_BAD_ARG; break; }
        d->ram_calib = t;
        break;
    }
    case GL_MSG_GET_CALIBRATION: LEN(0); p += gl_calib_encode(&d->ram_calib, p); break;
    case GL_MSG_IMU_ENABLE:
        LEN(3);
        /* default 400 Hz; never below 200 Hz: the anchor's 8 ms head-motion budget needs it (see docs/game-mode.md) */
        d->imu_rate = r16(a + 1) == 0 ? GL_IMU_RATE_DEFAULT : (r16(a + 1) > GL_IMU_RATE_MAX ? GL_IMU_RATE_MAX : (r16(a + 1) < GL_IMU_RATE_MIN ? GL_IMU_RATE_MIN : r16(a + 1)));
        if (d->drv.imu.enable(d->drv.imu.ctx, a[0] != 0, d->imu_rate) != 0) { st = GL_ST_HW; break; }
        d->imu_enabled = a[0] != 0;
        w16(&p, d->imu_rate);
        break;
    case GL_MSG_IMU_RECENTRE: LEN(0); if (d->drv.imu.recentre(d->drv.imu.ctx) != 0) st = GL_ST_HW; break;
    case GL_MSG_SET_CALIBRATION: {
        gl_calib_t t;
        if (!gl_calib_decode(a, n, &t)) { st = GL_ST_BAD_ARG; break; }
        d->ram_calib = t;
        push_dimming(d);
        break;
    }
    case GL_MSG_SAVE_CALIBRATION:
        LEN(0);
        if (d->ram_calib.generation <= d->flash_calib.generation) d->ram_calib.generation = d->flash_calib.generation + 1;
        d->ram_calib.valid = true;
        if (d->drv.store.save_calib(d->drv.store.ctx, &d->ram_calib) != 0) { st = GL_ST_FLASH; break; }
        d->flash_calib = d->ram_calib;
        break;
    case GL_MSG_RING_PAIRING:
        LEN(1);
        if (a[0] > 1) { st = GL_ST_BAD_ARG; break; }
        if (a[0]) gl_dev_ring_open_window(d, now);
        else { gl_ringlink_close_window(&d->ring); ring_notices(d, now); }
        break;
    case GL_MSG_RING_FORGET: LEN(0); gl_dev_ring_forget(d, now); break;
    case GL_MSG_GET_RING: {
        LEN(0);
        gl_ringstatus_t s;
        gl_ringlink_status(&d->ring, now, &s);
        *p++ = s.state; *p++ = s.battery; *p++ = s.reason; *p++ = s.window_s;
        wstr(&p, s.name);
        break;
    }
    case GL_MSG_SET_RING_MAPPING:
        LEN(2);
        if (gl_dev_set_mapping(d, a[0], a[1]) != 0) st = GL_ST_BAD_ARG;
        break;
    case GL_MSG_GET_RING_MAPPING:
        LEN(0);
        *p++ = GL_RING_KINDS;
        memcpy(p, d->mapping, GL_RING_KINDS);
        p += GL_RING_KINDS;
        break;
    case GL_MSG_RING_LEARN:
        LEN(1);
        if (a[0] != 255 && a[0] > GL_HID_SWIPE_DOWN) { st = GL_ST_BAD_ARG; break; }
        gl_dev_hid_learn(d, now, a[0] == 255 ? -1 : (int)a[0]);
        break;
    case GL_MSG_GET_HID_MAP:
        LEN(0);
        *p++ = d->hid_n;
        for (uint8_t i = 0; i < d->hid_n; i++) { w16(&p, d->hid[i].usage); *p++ = d->hid[i].target; }
        break;
    case GL_MSG_CLEAR_HID_MAP: LEN(0); gl_dev_hid_clear(d); break;
    case GL_MSG_HOST_CLAIM:
        LEN(2);
        if (r16(a) == 0) release_host(d);
        else {
            /* clamped: takeover after a vanished host must stay under 1 s (lease + 50 ms tick) */
            uint16_t l = r16(a) > GL_LEASE_MAX_MS ? GL_LEASE_MAX_MS : r16(a);
            d->host_owned = true; d->lease_ms = l; d->lease_expires = now + l;
        }
        break;
    default: st = GL_ST_UNKNOWN_MSG; break;
    }
done:
    resp[0] = st;
    *resp_len = st == GL_ST_OK ? (size_t)(p - resp) : 1;
#undef LEN
}
