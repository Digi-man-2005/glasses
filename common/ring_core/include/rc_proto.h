/* Ring GATT protocol v1 codec (protocol/ring.md). Portable C11, no platform dependencies: used by the
 * glasses firmware (BLE central), the ring firmware (BLE peripheral) and the host-side tests. */
#ifndef RC_PROTO_H
#define RC_PROTO_H
#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>

#define RC_PROTO_MAJOR 1
#define RC_PROTO_MINOR 0

typedef enum {
    RC_EV_PRESS_DOWN = 0,
    RC_EV_PRESS_UP = 1,
    RC_EV_PRESS = 2,
    RC_EV_DOUBLE_PRESS = 3,
    RC_EV_LONG_PRESS_START = 4,
    RC_EV_LONG_PRESS_RELEASE = 5,
    RC_EV_SWIPE_UP = 6,
    RC_EV_SWIPE_DOWN = 7,
    RC_EV_COUNT = 8
} rc_ev_t;

#define RC_EVENT_LEN 8
typedef struct { uint8_t seq; uint8_t kind; uint32_t ts_ms; uint8_t arg; } rc_event_t;

void rc_event_encode(const rc_event_t *e, uint8_t out[RC_EVENT_LEN]);
/* false: wrong length or unknown kind. The reserved byte is ignored. */
bool rc_event_decode(const uint8_t *in, size_t n, rc_event_t *e);

#define RC_CONFIG_LEN 7
typedef struct { uint16_t double_ms, long_ms; uint8_t swipe_min_speed, debounce_ms, flags; } rc_config_t;

void rc_config_defaults(rc_config_t *c);
bool rc_config_valid(const rc_config_t *c);
void rc_config_encode(const rc_config_t *c, uint8_t out[RC_CONFIG_LEN]);
/* false: wrong length or a value outside the ranges of ring.md §3 (nothing written) */
bool rc_config_decode(const uint8_t *in, size_t n, rc_config_t *c);

/* Compatible when the major version matches. */
bool rc_version_compatible(const uint8_t *in, size_t n);

/* Glasses RING_EVENT kind for a ring event (ring.md §7): tap 0, double 1, long 2, next 3, prev 4,
 * long release 5, press down 6, press up 7. */
uint8_t rc_to_glasses_kind(rc_ev_t k);

/* Event sequence tracking on the receiving side. */
typedef struct { bool have; uint8_t last; uint32_t lost; uint32_t dropped; } rc_seq_t;
typedef enum { RC_SEQ_NEW = 0, RC_SEQ_DUPLICATE = 1 } rc_seq_result_t;
/* A repeated seq (reconnect replay) is DUPLICATE; a jump forward counts skipped events in `lost`. */
rc_seq_result_t rc_seq_accept(rc_seq_t *s, uint8_t seq);

#endif
