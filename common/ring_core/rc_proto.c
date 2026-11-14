#include "rc_proto.h"
#include <string.h>

void rc_event_encode(const rc_event_t *e, uint8_t out[RC_EVENT_LEN]) {
    out[0] = e->seq;
    out[1] = e->kind;
    out[2] = (uint8_t)e->ts_ms;
    out[3] = (uint8_t)(e->ts_ms >> 8);
    out[4] = (uint8_t)(e->ts_ms >> 16);
    out[5] = (uint8_t)(e->ts_ms >> 24);
    out[6] = e->arg;
    out[7] = 0;
}

bool rc_event_decode(const uint8_t *in, size_t n, rc_event_t *e) {
    if (n != RC_EVENT_LEN || in[1] >= RC_EV_COUNT) return false;
    e->seq = in[0];
    e->kind = in[1];
    e->ts_ms = (uint32_t)in[2] | ((uint32_t)in[3] << 8) | ((uint32_t)in[4] << 16) | ((uint32_t)in[5] << 24);
    e->arg = in[6];
    return true;
}

void rc_config_defaults(rc_config_t *c) {
    c->double_ms = 300;
    c->long_ms = 600;
    c->swipe_min_speed = 20;
    c->debounce_ms = 20;
    c->flags = 1;
}

bool rc_config_valid(const rc_config_t *c) {
    return c->double_ms >= 100 && c->double_ms <= 800 && c->long_ms >= 300 && c->long_ms <= 2000 && c->debounce_ms >= 5 && c->debounce_ms <= 50 && c->long_ms > c->double_ms;
}

void rc_config_encode(const rc_config_t *c, uint8_t out[RC_CONFIG_LEN]) {
    out[0] = (uint8_t)c->double_ms;
    out[1] = (uint8_t)(c->double_ms >> 8);
    out[2] = (uint8_t)c->long_ms;
    out[3] = (uint8_t)(c->long_ms >> 8);
    out[4] = c->swipe_min_speed;
    out[5] = c->debounce_ms;
    out[6] = c->flags;
}

bool rc_config_decode(const uint8_t *in, size_t n, rc_config_t *c) {
    if (n != RC_CONFIG_LEN) return false;
    rc_config_t t = {(uint16_t)(in[0] | (in[1] << 8)), (uint16_t)(in[2] | (in[3] << 8)), in[4], in[5], in[6]};
    if (!rc_config_valid(&t)) return false;
    *c = t;
    return true;
}

bool rc_version_compatible(const uint8_t *in, size_t n) { return n >= 2 && in[0] == RC_PROTO_MAJOR; }

uint8_t rc_to_glasses_kind(rc_ev_t k) {
    switch (k) {
    case RC_EV_PRESS: return 0;
    case RC_EV_DOUBLE_PRESS: return 1;
    case RC_EV_LONG_PRESS_START: return 2;
    case RC_EV_SWIPE_UP: return 3;
    case RC_EV_SWIPE_DOWN: return 4;
    case RC_EV_LONG_PRESS_RELEASE: return 5;
    case RC_EV_PRESS_DOWN: return 6;
    case RC_EV_PRESS_UP: return 7;
    default: return 0xFF;
    }
}

rc_seq_result_t rc_seq_accept(rc_seq_t *s, uint8_t seq) {
    if (!s->have) { s->have = true; s->last = seq; return RC_SEQ_NEW; }
    uint8_t d = (uint8_t)(seq - s->last);
    if (d == 0 || d > 128) { s->dropped++; return RC_SEQ_DUPLICATE; } /* repeat or older than the last seen */
    s->lost += (uint32_t)d - 1u;
    s->last = seq;
    return RC_SEQ_NEW;
}
