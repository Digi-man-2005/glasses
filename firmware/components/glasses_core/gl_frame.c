#include "gl_frame.h"
#include <string.h>

uint16_t gl_crc16(const uint8_t *d, size_t n) {
    uint16_t crc = 0xFFFF;
    for (size_t i = 0; i < n; i++) {
        crc ^= (uint16_t)d[i] << 8;
        for (int b = 0; b < 8; b++) crc = (crc & 0x8000) ? (uint16_t)((crc << 1) ^ 0x1021) : (uint16_t)(crc << 1);
    }
    return crc;
}

size_t gl_cobs_encode(const uint8_t *in, size_t n, uint8_t *out) {
    size_t code_idx = 0, w = 1;
    uint8_t code = 1;
    out[0] = 0;
    for (size_t i = 0; i < n; i++) {
        if (in[i] == 0) {
            out[code_idx] = code;
            code_idx = w++;
            out[code_idx] = 0;
            code = 1;
        } else {
            out[w++] = in[i];
            if (++code == 0xFF) {
                out[code_idx] = code;
                code_idx = w++;
                out[code_idx] = 0;
                code = 1;
            }
        }
    }
    out[code_idx] = code;
    return w;
}

int gl_cobs_decode(const uint8_t *in, size_t n, uint8_t *out, size_t cap) {
    size_t i = 0, w = 0;
    while (i < n) {
        size_t code = in[i++];
        if (code == 0) return -1;
        size_t end = i + code - 1;
        if (end > n || w + (code - 1) > cap) return -1;
        memcpy(out + w, in + i, code - 1);
        w += code - 1;
        i = end;
        if (code != 0xFF && i < n) {
            if (w >= cap) return -1;
            out[w++] = 0;
        }
    }
    return (int)w;
}

int gl_frame_encode(uint8_t kind, uint16_t msg, uint16_t seq, const uint8_t *payload, size_t len, uint8_t *wire, size_t cap) {
    if (len > GL_MAX_PAYLOAD) return -1;
    uint8_t raw[GL_MAX_FRAME];
    raw[0] = GL_PROTO_VERSION;
    raw[1] = kind;
    raw[2] = (uint8_t)msg; raw[3] = (uint8_t)(msg >> 8);
    raw[4] = (uint8_t)seq; raw[5] = (uint8_t)(seq >> 8);
    raw[6] = (uint8_t)len; raw[7] = (uint8_t)(len >> 8);
    if (len) memcpy(raw + GL_HEADER_LEN, payload, len);
    uint16_t crc = gl_crc16(raw, GL_HEADER_LEN + len);
    raw[GL_HEADER_LEN + len] = (uint8_t)crc;
    raw[GL_HEADER_LEN + len + 1] = (uint8_t)(crc >> 8);
    size_t rawn = GL_HEADER_LEN + len + 2;
    if (cap < rawn + rawn / 254 + 2) return -1;
    size_t w = gl_cobs_encode(raw, rawn, wire);
    wire[w++] = 0;
    return (int)w;
}

void gl_rx_init(gl_rx_t *rx) { memset(rx, 0, sizeof *rx); }

gl_rx_result_t gl_rx_push(gl_rx_t *rx, uint8_t b, gl_frame_t *out) {
    if (b != 0) {
        if (rx->n >= sizeof rx->buf) { /* runaway garbage: drop until next delimiter */
            rx->n = 0;
            rx->bad_frames++;
            return GL_RX_BAD;
        }
        rx->buf[rx->n++] = b;
        return GL_RX_NONE;
    }
    if (rx->n == 0) return GL_RX_NONE;
    int dn = gl_cobs_decode(rx->buf, rx->n, rx->scratch, sizeof rx->scratch);
    rx->n = 0;
    if (dn < GL_HEADER_LEN + 2) { rx->bad_frames++; return GL_RX_BAD; }
    size_t body = (size_t)dn - 2;
    uint16_t crc = (uint16_t)(rx->scratch[body] | (rx->scratch[body + 1] << 8));
    if (gl_crc16(rx->scratch, body) != crc) { rx->bad_frames++; return GL_RX_BAD; }
    uint16_t len = (uint16_t)(rx->scratch[6] | (rx->scratch[7] << 8));
    if (len != body - GL_HEADER_LEN || len > GL_MAX_PAYLOAD || rx->scratch[0] != GL_PROTO_VERSION || rx->scratch[1] > GL_KIND_EVENT) {
        rx->bad_frames++;
        return GL_RX_BAD;
    }
    out->kind = rx->scratch[1];
    out->msg = (uint16_t)(rx->scratch[2] | (rx->scratch[3] << 8));
    out->seq = (uint16_t)(rx->scratch[4] | (rx->scratch[5] << 8));
    out->len = len;
    out->payload = rx->scratch + GL_HEADER_LEN;
    return GL_RX_FRAME;
}
