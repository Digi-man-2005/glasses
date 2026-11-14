#include "gl_store.h"
#include <string.h>

uint32_t gl_crc32(const uint8_t *d, size_t n);

static uint32_t rd32(const uint8_t *p) { return (uint32_t)p[0] | ((uint32_t)p[1] << 8) | ((uint32_t)p[2] << 16) | ((uint32_t)p[3] << 24); }
static void wr32(uint8_t *p, uint32_t v) { p[0] = (uint8_t)v; p[1] = (uint8_t)(v >> 8); p[2] = (uint8_t)(v >> 16); p[3] = (uint8_t)(v >> 24); }

void gl_slot_init(gl_slot_t *s, const gl_flash_t *fl, uint32_t a, uint32_t b, const char magic[4]) {
    memset(s, 0, sizeof *s);
    s->fl = fl;
    s->sec[0] = a;
    s->sec[1] = b;
    memcpy(s->magic, magic, 4);
}

/* Read and validate the record in sector index i. 1 valid, 0 not a record (garbage), 2 blank (erased),
 * -2 buffer too small, -3 read error. */
static int read_rec(gl_slot_t *s, int i, uint8_t *payload, size_t cap, size_t *len, uint32_t *gen) {
    uint8_t h[GL_SLOT_HEADER];
    uint32_t base = s->sec[i] * s->fl->sector_size;
    if (s->fl->read(s->fl->ctx, base, h, sizeof h) != 0) return -3;
    bool blank = true;
    for (size_t k = 0; k < sizeof h; k++) blank = blank && h[k] == 0xFF;
    if (blank) return 2;
    if (memcmp(h, s->magic, 4) != 0 || (h[4] | (h[5] << 8)) != 1) return 0;
    size_t n = (size_t)(h[10] | (h[11] << 8));
    if (n > GL_SLOT_MAX_PAYLOAD || n + GL_SLOT_OVERHEAD > s->fl->sector_size) return 0;
    uint8_t body[GL_SLOT_MAX_PAYLOAD + 4];
    if (s->fl->read(s->fl->ctx, base + GL_SLOT_HEADER, body, n + 4) != 0) return -3;
    uint8_t all[GL_SLOT_HEADER + GL_SLOT_MAX_PAYLOAD];
    memcpy(all, h, sizeof h);
    memcpy(all + sizeof h, body, n);
    if (gl_crc32(all, sizeof h + n) != rd32(body + n)) return 0;
    if (payload) {
        if (n > cap) return -2;
        memcpy(payload, body, n);
    }
    if (len) *len = n;
    if (gen) *gen = rd32(h + 6);
    return 1;
}

/* Which sector holds the newest valid record: 0/1, or -1 if none. */
static int newest(gl_slot_t *s, uint32_t *gen_out, int *err, int *garbage) {
    uint32_t g[2] = {0, 0};
    int v[2];
    for (int i = 0; i < 2; i++) {
        v[i] = read_rec(s, i, NULL, 0, NULL, &g[i]);
        if (v[i] == -3) { *err = 1; v[i] = 0; }
        if (v[i] == 0 && garbage) *garbage = 1;
    }
    int best = -1;
    if (v[0] == 1) best = 0;
    if (v[1] == 1 && (best < 0 || g[1] > g[0])) best = 1;
    if (gen_out) *gen_out = best < 0 ? 0 : g[best];
    return best;
}

uint32_t gl_slot_generation(gl_slot_t *s) {
    uint32_t g = 0;
    int err = 0;
    newest(s, &g, &err, NULL);
    return g;
}

int gl_slot_load(gl_slot_t *s, uint8_t *buf, size_t cap, size_t *len, uint32_t *gen) {
    int err = 0, garbage = 0;
    int i = newest(s, NULL, &err, &garbage);
    if (i < 0) return err ? -3 : (garbage ? -4 : -1);
    int r = read_rec(s, i, buf, cap, len, gen);
    return r == 1 ? 0 : (r == -2 ? -2 : -3);
}

int gl_slot_save(gl_slot_t *s, const uint8_t *payload, size_t len, uint32_t gen) {
    if (len > GL_SLOT_MAX_PAYLOAD || len + GL_SLOT_OVERHEAD > s->fl->sector_size) return -2;
    uint32_t cur = 0;
    int err = 0;
    int n = newest(s, &cur, &err, NULL);
    if (n >= 0 && gen <= cur) return -2;
    int target = n < 0 ? 0 : 1 - n; /* never touch the newest valid record */
    uint8_t rec[GL_SLOT_HEADER + GL_SLOT_MAX_PAYLOAD + 4];
    memcpy(rec, s->magic, 4);
    rec[4] = 1;
    rec[5] = 0;
    wr32(rec + 6, gen);
    rec[10] = (uint8_t)len;
    rec[11] = (uint8_t)(len >> 8);
    memcpy(rec + GL_SLOT_HEADER, payload, len);
    uint32_t crc = gl_crc32(rec, GL_SLOT_HEADER + len);
    uint32_t base = s->sec[target] * s->fl->sector_size;
    if (s->fl->erase(s->fl->ctx, s->sec[target]) != 0) return -1;
    s->erases[target]++;
    if (s->fl->program(s->fl->ctx, base, rec, GL_SLOT_HEADER + len) != 0) return -1;
    uint8_t c[4];
    wr32(c, crc);
    if (s->fl->program(s->fl->ctx, base + GL_SLOT_HEADER + len, c, 4) != 0) return -1; /* commit: LAST */
    /* read back: a record that does not verify is not committed */
    uint32_t g = 0;
    if (read_rec(s, target, NULL, 0, NULL, &g) != 1 || g != gen) return -1;
    return 0;
}

/* ---- settings ---- */
void gl_settings_defaults(gl_settings_t *s) {
    memset(s, 0, sizeof *s);
    s->dimming = 0;
}

size_t gl_settings_encode(const gl_settings_t *s, uint8_t *out) {
    size_t i = 0;
    out[i++] = 2; /* encoding version: v1 = dimming + mapping, v2 appends the bond and the HID table */
    out[i++] = (uint8_t)s->dimming;
    out[i++] = (uint8_t)(s->dimming >> 8);
    uint8_t n = s->mapping_n > GL_SETTINGS_MAP ? (uint8_t)GL_SETTINGS_MAP : s->mapping_n;
    out[i++] = n;
    memcpy(out + i, s->mapping, n);
    i += n;
    out[i++] = s->bond_present ? 1 : 0;
    if (s->bond_present) {
        out[i++] = s->bond_addr_type;
        memcpy(out + i, s->bond_addr, 6);
        i += 6;
        size_t nl = 0;
        while (nl < 16 && s->bond_name[nl]) nl++; /* bounded length (strnlen is POSIX, not C11) */
        out[i++] = (uint8_t)nl;
        memcpy(out + i, s->bond_name, nl);
        i += nl;
    }
    uint8_t hn = s->hid_n > GL_HID_MAP_MAX ? (uint8_t)GL_HID_MAP_MAX : s->hid_n;
    out[i++] = hn;
    for (uint8_t k = 0; k < hn; k++) {
        out[i++] = (uint8_t)s->hid[k].usage;
        out[i++] = (uint8_t)(s->hid[k].usage >> 8);
        out[i++] = s->hid[k].target;
    }
    return i;
}

bool gl_settings_decode(const uint8_t *in, size_t n, gl_settings_t *s) {
    if (n < 4 || in[0] < 1) return false;
    uint16_t dim = (uint16_t)(in[1] | (in[2] << 8));
    size_t mn = in[3];
    if (dim > 1000 || 4 + mn > n) return false;
    gl_settings_t t;
    gl_settings_defaults(&t);
    t.dimming = dim;
    t.mapping_n = (uint8_t)(mn > GL_SETTINGS_MAP ? GL_SETTINGS_MAP : mn);
    memcpy(t.mapping, in + 4, t.mapping_n);
    size_t i = 4 + mn;
    if (in[0] >= 2 && i < n) { /* v2 tail: bond, then the HID table; anything after is a newer version, ignored */
        size_t j = i;
        bool ok = true;
        if (in[j++]) {
            if (j + 8 > n) ok = false;
            else {
                t.bond_present = true;
                t.bond_addr_type = in[j++];
                memcpy(t.bond_addr, in + j, 6);
                j += 6;
                size_t nl = in[j++];
                if (nl > 16 || j + nl > n) ok = false;
                else { memcpy(t.bond_name, in + j, nl); t.bond_name[nl] = 0; j += nl; }
            }
        }
        if (ok && j < n) {
            size_t hn = in[j++];
            if (hn > GL_HID_MAP_MAX || j + hn * 3 > n) ok = false;
            else for (size_t k = 0; k < hn; k++, j += 3) { t.hid[k].usage = (uint16_t)(in[j] | (in[j + 1] << 8)); t.hid[k].target = in[j + 2]; t.hid_n = (uint8_t)(k + 1); }
        }
        if (!ok) return false; /* a damaged tail: treat the whole record as unusable rather than half-trust it */
    }
    *s = t;
    return true;
}

void gl_flashstore_init(gl_flashstore_t *fs, const gl_flash_t *fl) {
    gl_slot_init(&fs->calib, fl, 0, 1, "GLCL");
    gl_slot_init(&fs->settings, fl, 2, 3, "GLST");
}

static int fs_save_calib(void *ctx, const gl_calib_t *c) {
    gl_flashstore_t *fs = ctx;
    uint8_t blob[GL_SLOT_MAX_PAYLOAD];
    size_t n = gl_calib_encode(c, blob);
    return gl_slot_save(&fs->calib, blob, n, c->generation);
}

static int fs_load_calib(void *ctx, gl_calib_t *c) {
    gl_flashstore_t *fs = ctx;
    uint8_t blob[GL_SLOT_MAX_PAYLOAD];
    size_t n = 0;
    uint32_t gen = 0;
    int r = gl_slot_load(&fs->calib, blob, sizeof blob, &n, &gen);
    if (r != 0) return r == -4 ? -4 : -1;
    gl_calib_t t;
    if (!gl_calib_decode(blob, n, &t)) return -4; /* CRC ok but content invalid: treat as corrupt */
    t.generation = gen;
    *c = t;
    return 0;
}

static int fs_save_settings(void *ctx, const gl_settings_t *s) {
    gl_flashstore_t *fs = ctx;
    uint8_t b[GL_SLOT_MAX_PAYLOAD];
    size_t n = gl_settings_encode(s, b);
    return gl_slot_save(&fs->settings, b, n, gl_slot_generation(&fs->settings) + 1);
}

static int fs_load_settings(void *ctx, gl_settings_t *s) {
    gl_flashstore_t *fs = ctx;
    uint8_t b[GL_SLOT_MAX_PAYLOAD];
    size_t n = 0;
    uint32_t gen = 0;
    int r = gl_slot_load(&fs->settings, b, sizeof b, &n, &gen);
    if (r != 0) return r == -4 ? -4 : -1;
    return gl_settings_decode(b, n, s) ? 0 : -4;
}

void gl_store_bind(gl_store_t *out, gl_flashstore_t *fs) {
    out->save_calib = fs_save_calib;
    out->load_calib = fs_load_calib;
    out->save_settings = fs_save_settings;
    out->load_settings = fs_load_settings;
    out->ctx = fs;
}
