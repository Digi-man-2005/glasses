/* Power-loss-safe flash store (spec §4 "A/B ping-pong"), portable and host-tested.
 *
 * A *slot* is two sectors, A and B. Each holds at most one record:
 *   magic[4] | ver u16 | generation u32 | len u16 | payload | crc32   (little endian; crc over everything before it)
 * Saving erases the sector that does NOT hold the newest valid record, programs header and payload,
 * and programs the CRC word LAST. A record whose CRC does not match does not exist, so a cut at any
 * instant leaves the previous record intact. Flash can only clear bits when programmed; the code never
 * relies on setting one. */
#ifndef GL_STORE_H
#define GL_STORE_H
#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>
#include "gl_calib.h"

#define GL_SLOT_MAX_PAYLOAD 512u
#define GL_SLOT_HEADER 12u
#define GL_SLOT_OVERHEAD (GL_SLOT_HEADER + 4u)

typedef struct {
    int (*read)(void *ctx, uint32_t off, void *buf, size_t len);
    int (*program)(void *ctx, uint32_t off, const void *buf, size_t len); /* only clears bits */
    int (*erase)(void *ctx, uint32_t sector);
    uint32_t sector_size;
    uint32_t sector_count;
    void *ctx;
} gl_flash_t;

typedef struct {
    const gl_flash_t *fl;
    uint32_t sec[2];
    char magic[4];
    uint32_t erases[2]; /* RAM-only wear counters (this boot) */
} gl_slot_t;

void gl_slot_init(gl_slot_t *s, const gl_flash_t *fl, uint32_t sector_a, uint32_t sector_b, const char magic[4]);
/* 0 ok; -1 nothing stored (blank flash); -4 no valid record but the sectors hold data (corrupt or a
 * torn first write); -2 buffer too small; -3 flash read error */
int gl_slot_load(gl_slot_t *s, uint8_t *buf, size_t cap, size_t *len, uint32_t *gen);
/* 0 ok; -1 flash error (previous record still valid); -2 bad arguments (payload too big, or
 * gen not newer than the stored one: the record would be ignored at next boot) */
int gl_slot_save(gl_slot_t *s, const uint8_t *payload, size_t len, uint32_t gen);
/* Highest generation currently stored, or 0 when none. */
uint32_t gl_slot_generation(gl_slot_t *s);

/* ---- user settings (remembered across power cycles) ---- */
#define GL_SETTINGS_MAP 16u
#define GL_HID_MAP_MAX 16u
typedef struct {
    uint16_t usage; /* HID usage (keyboard 0x07xx, consumer 0x0C00+code) */
    uint8_t target; /* GL_HID_* */
} gl_hid_entry_t;
enum { GL_HID_BUTTON = 0, GL_HID_SWIPE_UP = 1, GL_HID_SWIPE_DOWN = 2 };

typedef struct {
    uint16_t dimming;                 /* permille, GAME-mode dimming remembered in STANDALONE */
    uint8_t mapping[GL_SETTINGS_MAP]; /* ring kind -> action; unused entries 0 */
    uint8_t mapping_n;                /* how many entries are meaningful */
    /* v2: the one bonded ring and the HID usage table */
    bool bond_present;
    uint8_t bond_addr_type, bond_addr[6];
    char bond_name[17];
    gl_hid_entry_t hid[GL_HID_MAP_MAX];
    uint8_t hid_n;
} gl_settings_t;

void gl_settings_defaults(gl_settings_t *s);
size_t gl_settings_encode(const gl_settings_t *s, uint8_t *out);
/* Tolerant: older/newer encodings decode, unknown tail ignored, bad values rejected (false). */
bool gl_settings_decode(const uint8_t *in, size_t n, gl_settings_t *s);

/* ---- the device's whole store: calibration slot + settings slot ---- */
#define GL_STORE_SECTORS 4u /* calib A,B ; settings A,B */
typedef struct {
    gl_slot_t calib, settings;
} gl_flashstore_t;

void gl_flashstore_init(gl_flashstore_t *fs, const gl_flash_t *fl);

/* What the device logic sees. The flash-backed implementation is `gl_store_bind`; the RAM stub is in
 * gl_stubs.c. Loads return 0 ok, -1 nothing stored, -4 stored data unusable (defaults apply; reported as a fault); saves return 0 ok, <0 error. */
typedef struct {
    int (*save_calib)(void *ctx, const gl_calib_t *c);
    int (*load_calib)(void *ctx, gl_calib_t *c);
    int (*save_settings)(void *ctx, const gl_settings_t *s);
    int (*load_settings)(void *ctx, gl_settings_t *s);
    void *ctx;
} gl_store_t;

/* Make `out` store into `fs` (flash). */
void gl_store_bind(gl_store_t *out, gl_flashstore_t *fs);
#endif
