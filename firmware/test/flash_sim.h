/* Simulated NOR flash with power-loss injection, for host tests.
 * - program can only clear bits (setting a 0 back to 1 is counted in `illegal_sets`)
 * - erase sets a sector to 0xFF
 * - every byte program is one "atom"; an erase is 16 atoms (256-byte chunks)
 * - when the atom budget runs out the power is cut: the interrupted byte is torn (only some of the
 *   bits to clear are cleared), an interrupted erase chunk is left with random bits, and every
 *   later call fails until flash_power_on() */
#ifndef FLASH_SIM_H
#define FLASH_SIM_H
#include <stdint.h>
#include <stdlib.h>
#include <string.h>
#include "gl_store.h"

#define FS_SECTOR 4096u
#define FS_SECTORS 8u
#define FS_ERASE_CHUNKS 16u

typedef struct {
    uint8_t mem[FS_SECTOR * FS_SECTORS];
    long budget;      /* atoms left before the power cut; <0 = unlimited */
    long used;        /* atoms consumed since the last reset_counters */
    bool dead;
    uint32_t rng;
    unsigned erase_count[FS_SECTORS];
    unsigned illegal_sets;
    unsigned cuts;
} fsim_t;

static uint32_t fsim_rand(fsim_t *f) { f->rng = f->rng * 1664525u + 1013904223u; return f->rng >> 8; }

static void fsim_init(fsim_t *f, uint32_t seed) {
    memset(f, 0, sizeof *f);
    memset(f->mem, 0xFF, sizeof f->mem);
    f->budget = -1;
    f->rng = seed;
}

static int fsim_read(void *c, uint32_t off, void *buf, size_t n) {
    fsim_t *f = c;
    if (f->dead || off + n > sizeof f->mem) return -1;
    memcpy(buf, f->mem + off, n);
    return 0;
}

/* returns true if this atom may complete; false = power cut now */
static bool fsim_atom(fsim_t *f) {
    f->used++;
    if (f->budget < 0) return true;
    if (f->budget == 0) { f->dead = true; f->cuts++; return false; }
    f->budget--;
    return true;
}

static int fsim_program(void *c, uint32_t off, const void *buf, size_t n) {
    fsim_t *f = c;
    const uint8_t *b = buf;
    if (f->dead || off + n > sizeof f->mem) return -1;
    for (size_t i = 0; i < n; i++) {
        uint8_t old = f->mem[off + i];
        if ((uint8_t)(b[i] & ~old)) f->illegal_sets++;
        if (!fsim_atom(f)) {
            /* torn byte: a random subset of the bits that should clear did */
            uint8_t clear = (uint8_t)(old & ~b[i]);
            f->mem[off + i] = (uint8_t)(old & ~(clear & (uint8_t)fsim_rand(f)));
            return -1;
        }
        f->mem[off + i] = (uint8_t)(old & b[i]);
    }
    return 0;
}

static int fsim_erase(void *c, uint32_t sector) {
    fsim_t *f = c;
    if (f->dead || sector >= FS_SECTORS) return -1;
    uint32_t base = sector * FS_SECTOR, chunk = FS_SECTOR / FS_ERASE_CHUNKS;
    for (uint32_t k = 0; k < FS_ERASE_CHUNKS; k++) {
        if (!fsim_atom(f)) {
            /* interrupted chunk: arbitrary bits set (some cells erased, some not) */
            for (uint32_t i = 0; i < chunk; i++) f->mem[base + k * chunk + i] |= (uint8_t)fsim_rand(f);
            return -1;
        }
        memset(f->mem + base + k * chunk, 0xFF, chunk);
    }
    f->erase_count[sector]++;
    return 0;
}

static gl_flash_t fsim_ops(fsim_t *f) {
    gl_flash_t o = {fsim_read, fsim_program, fsim_erase, FS_SECTOR, FS_SECTORS, f};
    return o;
}

static void fsim_power_on(fsim_t *f) { f->dead = false; f->budget = -1; }
#endif
