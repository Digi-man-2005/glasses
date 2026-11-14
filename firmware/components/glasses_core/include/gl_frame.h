/* COBS framing + CRC-16 + frame header (protocol/spec.md §2). Portable C11, no allocation. */
#ifndef GL_FRAME_H
#define GL_FRAME_H
#include <stddef.h>
#include <stdint.h>

#define GL_PROTO_VERSION 1
#define GL_HEADER_LEN 8
#define GL_MAX_PAYLOAD 244
#define GL_MAX_FRAME (GL_HEADER_LEN + GL_MAX_PAYLOAD + 2)
#define GL_MAX_WIRE (GL_MAX_FRAME + GL_MAX_FRAME / 254 + 3)

enum { GL_KIND_REQUEST = 0, GL_KIND_RESPONSE = 1, GL_KIND_EVENT = 2 };

typedef struct {
    uint8_t kind;
    uint16_t msg;
    uint16_t seq;
    uint16_t len;
    const uint8_t *payload; /* points into the decoder's scratch buffer */
} gl_frame_t;

uint16_t gl_crc16(const uint8_t *data, size_t n);
/* Returns encoded length (no delimiter). `out` needs n + n/254 + 1 bytes. */
size_t gl_cobs_encode(const uint8_t *in, size_t n, uint8_t *out);
/* Returns decoded length, or -1 on malformed input. out may alias nothing. */
int gl_cobs_decode(const uint8_t *in, size_t n, uint8_t *out, size_t out_cap);

/* Build a full wire frame including the trailing 0x00. Returns length or -1. */
int gl_frame_encode(uint8_t kind, uint16_t msg, uint16_t seq, const uint8_t *payload, size_t len, uint8_t *wire, size_t cap);

typedef enum { GL_RX_NONE = 0, GL_RX_FRAME = 1, GL_RX_BAD = 2 } gl_rx_result_t;

/* Streaming receiver: feed bytes one at a time. */
typedef struct {
    uint8_t buf[GL_MAX_WIRE];
    size_t n;
    uint8_t scratch[GL_MAX_FRAME];
    uint32_t bad_frames;
} gl_rx_t;

void gl_rx_init(gl_rx_t *rx);
gl_rx_result_t gl_rx_push(gl_rx_t *rx, uint8_t byte, gl_frame_t *out);
#endif
