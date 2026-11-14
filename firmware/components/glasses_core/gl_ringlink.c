#include "gl_ringlink.h"
#include <stdio.h>
#include <string.h>

static void copy_name(char *dst, const char *src) {
    size_t n = src ? strlen(src) : 0;
    if (n > GL_RING_NAME_MAX) n = GL_RING_NAME_MAX;
    if (n) memcpy(dst, src, n);
    dst[n] = 0;
}

static void notice(gl_ringlink_t *l, uint8_t state, uint8_t reason, const char *name) {
    memset(&l->notice, 0, sizeof l->notice);
    l->notice.state = state;
    l->notice.reason = reason;
    l->notice.battery = l->battery;
    copy_name(l->notice.name, name);
    l->has_notice = true;
}

void gl_ringlink_init(gl_ringlink_t *l) {
    memset(l, 0, sizeof *l);
    l->battery = 255;
}

void gl_ringlink_set_bond(gl_ringlink_t *l, const gl_bond_t *b) {
    l->bond = *b;
    l->bond.name[GL_RING_NAME_MAX] = 0;
}

void gl_ringlink_open_window(gl_ringlink_t *l, uint32_t now) {
    l->window_open = true;
    l->window_until = now + GL_PAIR_WINDOW_MS;
    l->pairing_name[0] = 0;
}

void gl_ringlink_close_window(gl_ringlink_t *l) { l->window_open = false; }

bool gl_ringlink_may_bond(const gl_ringlink_t *l, uint32_t now) { return l->window_open && (int32_t)(now - l->window_until) < 0; }

void gl_ringlink_forget(gl_ringlink_t *l, uint32_t now) {
    (void)now;
    char name[GL_RING_NAME_MAX + 1];
    copy_name(name, l->bond.name);
    bool had = l->bond.present;
    memset(&l->bond, 0, sizeof l->bond);
    l->connected = l->connecting = false;
    l->battery = 255;
    l->window_open = false;
    l->forget_pending = true;
    l->bond_dirty = true;
    notice(l, GL_RS_FORGOTTEN, had ? GL_RR_NONE : GL_RR_NONE, name);
}

void gl_ringlink_forget_done(gl_ringlink_t *l) { l->forget_pending = false; }

void gl_ringlink_connecting(gl_ringlink_t *l) { l->connecting = true; }

void gl_ringlink_connected(gl_ringlink_t *l) {
    l->connected = true;
    l->connecting = false;
}

void gl_ringlink_disconnected(gl_ringlink_t *l) {
    l->connected = l->connecting = false;
    l->battery = 255;
}

bool gl_ringlink_bonded(gl_ringlink_t *l, uint32_t now, uint8_t addr_type, const uint8_t addr[6], const char *name) {
    if (!gl_ringlink_may_bond(l, now)) {
        notice(l, GL_RS_PAIR_FAILED, GL_RR_WINDOW_CLOSED, name);
        return false;
    }
    l->bond.present = true;
    l->bond.addr_type = addr_type;
    memcpy(l->bond.addr, addr, 6);
    copy_name(l->bond.name, name && name[0] ? name : "Ring");
    l->window_open = false;
    l->bond_dirty = true;
    l->connected = true;
    l->connecting = false;
    notice(l, GL_RS_PAIRED, GL_RR_NONE, l->bond.name);
    return true;
}

void gl_ringlink_pair_failed(gl_ringlink_t *l, uint8_t reason) {
    notice(l, GL_RS_PAIR_FAILED, reason, l->pairing_name);
}

void gl_ringlink_incompatible(gl_ringlink_t *l) {
    notice(l, GL_RS_INCOMPATIBLE, GL_RR_INCOMPATIBLE, l->bond.name);
}

void gl_ringlink_battery(gl_ringlink_t *l, uint8_t percent) { l->battery = percent > 100 ? 255 : percent; }

void gl_ringlink_tick(gl_ringlink_t *l, uint32_t now) {
    if (l->window_open && (int32_t)(now - l->window_until) >= 0) {
        l->window_open = false;
        notice(l, GL_RS_PAIR_FAILED, GL_RR_TIMEOUT, "");
    }
}

void gl_ringlink_status(const gl_ringlink_t *l, uint32_t now, gl_ringstatus_t *out) {
    memset(out, 0, sizeof *out);
    out->battery = l->battery;
    copy_name(out->name, l->bond.name);
    if (l->window_open) {
        out->state = GL_RS_PAIRING_OPEN;
        uint32_t left = (int32_t)(l->window_until - now) > 0 ? l->window_until - now : 0;
        out->window_s = (uint8_t)((left + 999) / 1000);
    } else if (l->connected) {
        out->state = GL_RS_CONNECTED;
    } else if (l->connecting) {
        out->state = GL_RS_CONNECTING;
    } else if (l->bond.present) {
        out->state = GL_RS_SEARCHING;
    } else {
        out->state = GL_RS_NONE;
    }
}

bool gl_ringlink_take_notice(gl_ringlink_t *l, gl_ringstatus_t *out) {
    if (!l->has_notice) return false;
    *out = l->notice;
    l->has_notice = false;
    return true;
}

const char *gl_ringlink_text(const gl_ringstatus_t *s, char *buf, unsigned cap) {
    static const char *why[] = {"", "no ring found in time", "authentication failed", "pairing window is closed", "ring protocol version not supported", "bond lost", "the remote table is full"};
    buf[0] = 0;
    switch (s->state) {
    case GL_RS_PAIRED: snprintf(buf, cap, "Ring paired: %s", s->name); break;
    case GL_RS_PAIR_FAILED: snprintf(buf, cap, "Ring pairing failed: %s", s->reason < 7 ? why[s->reason] : "error"); break;
    case GL_RS_HID_LEARNED: snprintf(buf, cap, "Remote learned: %s", s->name); break;
    case GL_RS_HID_LEARN_FAILED: snprintf(buf, cap, "Remote learn failed: %s", s->reason < 7 ? why[s->reason] : "error"); break;
    case GL_RS_FORGOTTEN: snprintf(buf, cap, "Ring forgotten"); break;
    case GL_RS_INCOMPATIBLE: snprintf(buf, cap, "Ring not supported (protocol version)"); break;
    case GL_RS_PAIRING_OPEN: snprintf(buf, cap, "Ring pairing open (%us)", (unsigned)s->window_s); break;
    default: break;
    }
    return buf;
}
