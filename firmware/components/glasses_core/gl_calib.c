#include "gl_calib.h"
#include <string.h>

void gl_calib_defaults(gl_calib_t *c) {
    memset(c, 0, sizeof *c);
    c->curve_n = 2;
    c->curve_in[1] = c->curve_out[1] = 1000;
}

static int16_t abs16(int16_t v) { return v < 0 ? (int16_t)-v : v; }

bool gl_calib_validate(const gl_calib_t *c) {
    if (abs16(c->left_x) > GL_OFFSET_LIMIT || abs16(c->left_y) > GL_OFFSET_LIMIT || abs16(c->right_x) > GL_OFFSET_LIMIT || abs16(c->right_y) > GL_OFFSET_LIMIT) return false;
    if (c->curve_n < 2 || c->curve_n > GL_MAX_CURVE) return false;
    for (int i = 0; i < c->curve_n; i++) {
        if (c->curve_in[i] > 1000 || c->curve_out[i] > 1000) return false;
        if (i && c->curve_in[i] <= c->curve_in[i - 1]) return false;
    }
    return strlen(c->note) <= GL_MAX_NOTE;
}

static void p16(uint8_t **p, uint16_t v) { *(*p)++ = (uint8_t)v; *(*p)++ = (uint8_t)(v >> 8); }
static void p32(uint8_t **p, uint32_t v) { p16(p, (uint16_t)v); p16(p, (uint16_t)(v >> 16)); }

size_t gl_calib_encode(const gl_calib_t *c, uint8_t *out) {
    uint8_t *p = out;
    *p++ = GL_CALIB_VERSION;
    *p++ = c->valid ? 1 : 0;
    p32(&p, c->generation);
    p16(&p, (uint16_t)c->left_x); p16(&p, (uint16_t)c->left_y);
    p16(&p, (uint16_t)c->right_x); p16(&p, (uint16_t)c->right_y);
    p16(&p, c->ipd_mm_x10);
    *p++ = c->curve_n;
    for (int i = 0; i < c->curve_n; i++) { p16(&p, c->curve_in[i]); p16(&p, c->curve_out[i]); }
    size_t nl = strlen(c->note);
    *p++ = (uint8_t)nl;
    memcpy(p, c->note, nl);
    p += nl;
    return (size_t)(p - out);
}

bool gl_calib_decode(const uint8_t *in, size_t n, gl_calib_t *c) {
    size_t i = 0;
#define NEED(k) do { if (i + (k) > n) return false; } while (0)
#define R16(dst) do { NEED(2); (dst) = (uint16_t)(in[i] | (in[i + 1] << 8)); i += 2; } while (0)
    gl_calib_t t;
    memset(&t, 0, sizeof t);
    NEED(2);
    if (in[0] != GL_CALIB_VERSION) return false;
    t.valid = in[1] & 1;
    i = 2;
    NEED(4);
    t.generation = (uint32_t)in[2] | ((uint32_t)in[3] << 8) | ((uint32_t)in[4] << 16) | ((uint32_t)in[5] << 24);
    i += 4;
    uint16_t v;
    R16(v); t.left_x = (int16_t)v; R16(v); t.left_y = (int16_t)v;
    R16(v); t.right_x = (int16_t)v; R16(v); t.right_y = (int16_t)v;
    R16(t.ipd_mm_x10);
    NEED(1);
    t.curve_n = in[i++];
    if (t.curve_n > GL_MAX_CURVE) return false;
    for (int k = 0; k < t.curve_n; k++) { R16(t.curve_in[k]); R16(t.curve_out[k]); }
    NEED(1);
    size_t nl = in[i++];
    if (nl > GL_MAX_NOTE) return false;
    NEED(nl);
    memcpy(t.note, in + i, nl);
    i += nl;
    if (i != n || !gl_calib_validate(&t)) return false;
    *c = t;
    return true;
#undef NEED
#undef R16
}

uint16_t gl_calib_dim_output(const gl_calib_t *c, uint16_t req) {
    int32_t x = req > 1000 ? 1000 : req;
    if (x <= c->curve_in[0]) return c->curve_out[0];
    for (int i = 1; i < c->curve_n; i++) {
        if (x <= c->curve_in[i]) {
            int32_t x0 = c->curve_in[i - 1], y0 = c->curve_out[i - 1], x1 = c->curve_in[i], y1 = c->curve_out[i];
            int32_t num = (y1 - y0) * (x - x0), den = x1 - x0;
            int32_t sgn = num > 0 ? 1 : (num < 0 ? -1 : 0);
            return (uint16_t)(y0 + (num + den / 2 * sgn) / den); /* same rounding as the Rust reference */
        }
    }
    return c->curve_out[c->curve_n - 1];
}

uint32_t gl_crc32(const uint8_t *d, size_t n) {
    uint32_t crc = 0xFFFFFFFFu;
    for (size_t i = 0; i < n; i++) {
        crc ^= d[i];
        for (int b = 0; b < 8; b++) crc = (crc & 1) ? (crc >> 1) ^ 0xEDB88320u : crc >> 1;
    }
    return ~crc;
}

size_t gl_calib_record_encode(const gl_calib_t *c, uint8_t *out) {
    uint8_t blob[GL_MAX_CURVE * 4 + 64];
    size_t bl = gl_calib_encode(c, blob);
    uint8_t *p = out;
    memcpy(p, "GLCL", 4);
    p += 4;
    p16(&p, 1);
    p32(&p, c->generation);
    p16(&p, (uint16_t)bl);
    memcpy(p, blob, bl);
    p += bl;
    p32(&p, gl_crc32(out, (size_t)(p - out)));
    return (size_t)(p - out);
}

bool gl_calib_record_decode(const uint8_t *in, size_t n, gl_calib_t *c) {
    if (n < 16 || memcmp(in, "GLCL", 4) != 0) return false;
    uint16_t ver = (uint16_t)(in[4] | (in[5] << 8));
    uint16_t bl = (uint16_t)(in[10] | (in[11] << 8));
    if (ver != 1 || (size_t)12 + bl + 4 > n) return false;
    uint32_t want = (uint32_t)in[12 + bl] | ((uint32_t)in[13 + bl] << 8) | ((uint32_t)in[14 + bl] << 16) | ((uint32_t)in[15 + bl] << 24);
    if (gl_crc32(in, 12 + bl) != want) return false;
    return gl_calib_decode(in + 12, bl, c);
}

int gl_calib_pick(const uint8_t *a, size_t an, const uint8_t *b, size_t bn, gl_calib_t *out) {
    gl_calib_t ca, cb;
    bool va = gl_calib_record_decode(a, an, &ca), vb = gl_calib_record_decode(b, bn, &cb);
    if (!va && !vb) return -1;
    if (va && (!vb || ca.generation >= cb.generation)) { *out = ca; return 0; }
    *out = cb;
    return 1;
}
