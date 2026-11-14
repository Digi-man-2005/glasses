/* Host tests for the portable ring core: codec bytes and gesture timelines must match the Rust
 * reference (protocol/ring_vectors.json, generated header). */
#include <stdio.h>
#include <string.h>
#include "ring_vectors_gen.h"
#include "rc_gesture.h"
#include "rc_proto.h"

static int checks, failures;
#define CHECK(c) do { checks++; if (!(c)) { failures++; printf("FAIL %s:%d: %s\n", __FILE__, __LINE__, #c); } } while (0)

static void test_events(void) {
    for (int i = 0; i < RCV_EVENTS_N; i++) {
        const rcv_event_t *v = &rcv_events[i];
        rc_event_t e = {v->seq, v->kind, v->ts_ms, v->arg};
        uint8_t b[RC_EVENT_LEN];
        rc_event_encode(&e, b);
        CHECK(v->len == RC_EVENT_LEN && memcmp(b, v->bytes, RC_EVENT_LEN) == 0);
        rc_event_t d;
        CHECK(rc_event_decode(v->bytes, v->len, &d) && d.seq == v->seq && d.kind == v->kind && d.ts_ms == v->ts_ms && d.arg == v->arg);
        CHECK(rc_to_glasses_kind((rc_ev_t)v->kind) == v->glasses_kind);
    }
    for (int i = 0; i < RCV_BAD_EVENTS_N; i++) { rc_event_t d; CHECK(!rc_event_decode(rcv_bad_events[i].bytes, rcv_bad_events[i].len, &d)); }
    /* the reserved byte is ignored */
    uint8_t r[8] = {1, 2, 0, 0, 0, 0, 0, 0xFF};
    rc_event_t d; CHECK(rc_event_decode(r, 8, &d));
    CHECK(rc_to_glasses_kind(RC_EV_COUNT) == 0xFF);
}

static void test_config_and_version(void) {
    for (int i = 0; i < RCV_CONFIGS_N; i++) {
        const rcv_config_t *v = &rcv_configs[i];
        rc_config_t c = {v->double_ms, v->long_ms, v->swipe_min_speed, v->debounce_ms, v->flags};
        uint8_t b[RC_CONFIG_LEN];
        rc_config_encode(&c, b);
        CHECK(memcmp(b, v->bytes, RC_CONFIG_LEN) == 0);
        rc_config_t d;
        CHECK(rc_config_decode(v->bytes, v->len, &d) && d.double_ms == v->double_ms && d.long_ms == v->long_ms && d.flags == v->flags);
    }
    rc_config_t def; rc_config_defaults(&def);
    CHECK(strcmp(rcv_configs[0].name, "default") == 0 && def.double_ms == rcv_configs[0].double_ms && def.long_ms == rcv_configs[0].long_ms && def.swipe_min_speed == rcv_configs[0].swipe_min_speed && def.debounce_ms == rcv_configs[0].debounce_ms && def.flags == rcv_configs[0].flags);
    for (int i = 0; i < RCV_BAD_CONFIGS_N; i++) {
        rc_config_t keep = def, c = def;
        c.double_ms = 123;
        CHECK(!rc_config_decode(rcv_bad_configs[i].bytes, rcv_bad_configs[i].len, &c) && c.double_ms == 123); /* nothing written on reject */
        (void)keep;
    }
    CHECK(rc_version_compatible(rcv_version, 2) && !rc_version_compatible((const uint8_t[]){2, 0}, 2) && !rc_version_compatible(rcv_version, 1));
    CHECK(rcv_version[0] == RC_PROTO_MAJOR && rcv_version[1] == RC_PROTO_MINOR);
}

static void test_timelines(void) {
    for (int i = 0; i < RCV_TIMELINES_N; i++) {
        const rcv_timeline_t *tl = &rcv_timelines[i];
        rc_config_t cfg;
        CHECK(rc_config_decode(tl->cfg, RC_CONFIG_LEN, &cfg));
        rc_gesture_t g; rc_gesture_init(&g, &cfg);
        bool level = false;
        size_t got = 0;
        int ok = 1;
        for (uint32_t t = 0; t <= tl->until_ms; t += tl->step_ms) {
            for (size_t k = 0; k < tl->n_edges; k++) if (tl->edges[k].t == t) level = tl->edges[k].level != 0;
            rc_ev_t ev[RC_GESTURE_MAX_EVENTS];
            int n = rc_gesture_update(&g, t, level, ev);
            for (int j = 0; j < n; j++) {
                if (got >= tl->n_events || tl->events[got].t != t || tl->events[got].kind != ev[j]) ok = 0;
                got++;
            }
        }
        if (got != tl->n_events) ok = 0;
        if (!ok) printf("  timeline %s differs from the Rust reference\n", tl->name);
        CHECK(ok);
    }
}

static void test_swipe_and_seq(void) {
    rc_config_t c; rc_config_defaults(&c);
    rc_gesture_t g; rc_gesture_init(&g, &c);
    rc_ev_t e;
    CHECK(rc_gesture_swipe(&g, true, 100, &e) && e == RC_EV_SWIPE_UP);
    CHECK(rc_gesture_swipe(&g, false, 20, &e) && e == RC_EV_SWIPE_DOWN);
    CHECK(!rc_gesture_swipe(&g, true, 19, &e));
    /* sequence tracking: new, duplicate (reconnect replay), gap counted, wraparound */
    rc_seq_t s; memset(&s, 0, sizeof s);
    CHECK(rc_seq_accept(&s, 250) == RC_SEQ_NEW);
    CHECK(rc_seq_accept(&s, 250) == RC_SEQ_DUPLICATE);
    CHECK(rc_seq_accept(&s, 251) == RC_SEQ_NEW && s.lost == 0);
    CHECK(rc_seq_accept(&s, 254) == RC_SEQ_NEW && s.lost == 2);
    CHECK(rc_seq_accept(&s, 1) == RC_SEQ_NEW && s.lost == 2 + 2); /* 254 -> 255, 0 lost, 1 arrives */
    CHECK(rc_seq_accept(&s, 0) == RC_SEQ_DUPLICATE);              /* older than the last seen */
    CHECK(s.dropped == 2);
}

int main(void) {
    test_events();
    test_config_and_version();
    test_timelines();
    test_swipe_and_seq();
    printf("ring_core: %d checks, %d failures\n", checks, failures);
    return failures ? 1 : 0;
}
