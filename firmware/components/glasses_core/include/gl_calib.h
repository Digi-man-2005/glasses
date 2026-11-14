/* Calibration blob (spec §4) and dimming-curve maths. */
#ifndef GL_CALIB_H
#define GL_CALIB_H
#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>

#define GL_CALIB_VERSION 1
#define GL_OFFSET_LIMIT 200
#define GL_MAX_CURVE 16
#define GL_MAX_NOTE 48

typedef struct {
    bool valid;
    uint32_t generation;
    int16_t left_x, left_y, right_x, right_y;
    uint16_t ipd_mm_x10;
    uint8_t curve_n;
    uint16_t curve_in[GL_MAX_CURVE], curve_out[GL_MAX_CURVE];
    char note[GL_MAX_NOTE + 1];
} gl_calib_t;

void gl_calib_defaults(gl_calib_t *c);
bool gl_calib_validate(const gl_calib_t *c);
size_t gl_calib_encode(const gl_calib_t *c, uint8_t *out); /* returns length */
bool gl_calib_decode(const uint8_t *in, size_t n, gl_calib_t *c); /* validates */
uint16_t gl_calib_dim_output(const gl_calib_t *c, uint16_t requested_permille);

/* Flash record (A/B ping-pong, spec §4): "GLCL" ver u16 gen u32 len u16 blob crc32 */
uint32_t gl_crc32(const uint8_t *d, size_t n);
size_t gl_calib_record_encode(const gl_calib_t *c, uint8_t *out); /* returns length */
bool gl_calib_record_decode(const uint8_t *in, size_t n, gl_calib_t *c);
/* Pick the newer valid record of two sectors. Returns 0/1 index, or -1 if neither valid. */
int gl_calib_pick(const uint8_t *a, size_t an, const uint8_t *b, size_t bn, gl_calib_t *out);
#endif
