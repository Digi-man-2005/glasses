/* Host tests for the flash store: records, A/B alternation, and power loss at EVERY point. */
#include <stdio.h>
#include <string.h>
#include "flash_sim.h"
#include "gl_dev.h"
#include "gl_store.h"

static int checks, failures;
#define CHECK(c) do { checks++; if (!(c)) { failures++; printf("FAIL %s:%d: %s\n", __FILE__, __LINE__, #c); } } while (0)

static void payload_of(uint8_t *p, size_t n, uint8_t seed) { for (size_t i = 0; i < n; i++) p[i] = (uint8_t)(seed * 31 + i * 7 + 1); }

static int load(gl_slot_t *s, uint8_t *buf, size_t *n, uint32_t *g) { return gl_slot_load(s, buf, GL_SLOT_MAX_PAYLOAD, n, g); }

static void test_basic(void) {
    fsim_t f; fsim_init(&f, 1);
    gl_flash_t fl = fsim_ops(&f);
    gl_slot_t s; gl_slot_init(&s, &fl, 0, 1, "TEST");
    uint8_t buf[GL_SLOT_MAX_PAYLOAD], p[100];
    size_t n; uint32_t g;
    CHECK(load(&s, buf, &n, &g) == -1);                 /* blank flash: nothing stored, not a fault */
    payload_of(p, 100, 1);
    CHECK(gl_slot_save(&s, p, 100, 1) == 0);
    CHECK(load(&s, buf, &n, &g) == 0 && n == 100 && g == 1 && memcmp(buf, p, 100) == 0);
    payload_of(p, 60, 2);
    CHECK(gl_slot_save(&s, p, 60, 2) == 0);
    CHECK(load(&s, buf, &n, &g) == 0 && n == 60 && g == 2 && memcmp(buf, p, 60) == 0);
    /* the two records live in different sectors, newest wins, and a third save reuses the older one */
    CHECK(f.erase_count[0] == 1 && f.erase_count[1] == 1);
    payload_of(p, 10, 3);
    CHECK(gl_slot_save(&s, p, 10, 3) == 0 && f.erase_count[0] == 2 && f.erase_count[1] == 1);
    /* generation must go forward; oversize refused; nothing changes on refusal */
    CHECK(gl_slot_save(&s, p, 10, 3) == -2 && gl_slot_save(&s, p, 10, 2) == -2);
    CHECK(gl_slot_save(&s, p, GL_SLOT_MAX_PAYLOAD + 1, 9) == -2);
    CHECK(load(&s, buf, &n, &g) == 0 && g == 3 && n == 10);
    CHECK(f.illegal_sets == 0);
    /* a different magic does not see these records */
    gl_slot_t o; gl_slot_init(&o, &fl, 0, 1, "OTHR");
    CHECK(load(&o, buf, &n, &g) == -4);
    /* flipping a bit anywhere in the newest record falls back to the previous one */
    uint32_t base0 = 0 * FS_SECTOR; /* generation 3 is in sector 0 */
    f.mem[base0 + GL_SLOT_HEADER + 3] ^= 0x04;
    CHECK(load(&s, buf, &n, &g) == 0 && g == 2 && n == 60);
    /* both corrupt: reported as corrupt (-4), defaults apply */
    f.mem[FS_SECTOR + 14] ^= 0x01;
    CHECK(load(&s, buf, &n, &g) == -4);
    /* and the slot recovers: the next save works and wins */
    payload_of(p, 20, 4);
    CHECK(gl_slot_save(&s, p, 20, 10) == 0 && load(&s, buf, &n, &g) == 0 && g == 10 && n == 20);
    /* buffer too small */
    CHECK(gl_slot_load(&s, buf, 5, &n, &g) == -2);
}

/* Reboot: power back on, brand new slot object (no RAM state survives). */
static void reboot(fsim_t *f, gl_slot_t *s, const gl_flash_t *fl, uint32_t a, uint32_t b, const char *m) {
    fsim_power_on(f);
    gl_slot_init(s, fl, a, b, m);
}

/* Atoms one save() consumes from this flash state (dry run on a copy). */
static long dry_atoms(const fsim_t *src, const uint8_t *p, size_t n, uint32_t gen) {
    fsim_t c = *src;
    c.used = 0;
    gl_flash_t fl = fsim_ops(&c);
    gl_slot_t s; gl_slot_init(&s, &fl, 0, 1, "TEST");
    if (gl_slot_save(&s, p, n, gen) != 0) return -1;
    return c.used;
}

/* Prepare a flash holding `have` records (0, 1 or 2) of the given sizes/generations. */
static void prepare(fsim_t *f, int have, size_t n1, size_t n2, uint32_t seed) {
    fsim_init(f, seed);
    gl_flash_t fl = fsim_ops(f);
    gl_slot_t s; gl_slot_init(&s, &fl, 0, 1, "TEST");
    uint8_t p[GL_SLOT_MAX_PAYLOAD];
    if (have >= 1) { payload_of(p, n1, 1); gl_slot_save(&s, p, n1, 1); }
    if (have >= 2) { payload_of(p, n2, 2); gl_slot_save(&s, p, n2, 2); }
}

/* After a reboot the slot must hold exactly one complete record that was either saved before the
 * cut or is the one being written; never a mix, never nothing when something existed before. */
static int holds(fsim_t *f, uint32_t *gen_out, size_t *n_out, uint8_t *buf) {
    gl_flash_t fl = fsim_ops(f);
    gl_slot_t s; reboot(f, &s, &fl, 0, 1, "TEST");
    return gl_slot_load(&s, buf, GL_SLOT_MAX_PAYLOAD, n_out, gen_out);
}

static void test_power_cut_at_every_point(void) {
    const size_t sizes[][2] = {{20, 50}, {300, 17}, {500, 500}, {1, 1}};
    long total_cuts = 0;
    for (int have = 0; have <= 2; have++) {
        for (unsigned sz = 0; sz < sizeof sizes / sizeof *sizes; sz++) {
            for (uint32_t seed = 1; seed <= 3; seed++) {
                fsim_t base;
                prepare(&base, have, sizes[sz][0], sizes[sz][1], seed);
                size_t newn = 123 + sz * 40;
                uint8_t np[GL_SLOT_MAX_PAYLOAD];
                payload_of(np, newn, 9);
                uint32_t newgen = (uint32_t)have + 1;
                long atoms = dry_atoms(&base, np, newn, newgen);
                CHECK(atoms > 0);
                for (long cut = 0; cut <= atoms; cut++) {
                    fsim_t f = base;
                    f.rng = seed * 977u + (uint32_t)cut;
                    f.budget = cut;
                    gl_flash_t fl = fsim_ops(&f);
                    gl_slot_t s; gl_slot_init(&s, &fl, 0, 1, "TEST");
                    int r = gl_slot_save(&s, np, newn, newgen);
                    if (cut < atoms) { CHECK(r != 0); total_cuts++; }
                    uint8_t buf[GL_SLOT_MAX_PAYLOAD];
                    size_t n = 0; uint32_t g = 0;
                    int lr = holds(&f, &g, &n, buf);
                    uint8_t oldp[GL_SLOT_MAX_PAYLOAD];
                    if (r == 0) {
                        /* it said OK: it must be the new record */
                        CHECK(lr == 0 && g == newgen && n == newn && memcmp(buf, np, n) == 0);
                    } else if (have == 0) {
                        /* nothing before: either nothing/torn-first-write, or the complete new record */
                        CHECK(lr != 0 || (g == newgen && n == newn && memcmp(buf, np, n) == 0));
                    } else {
                        /* something before: we must still have a complete record: the old or the new */
                        size_t on = have == 1 ? sizes[sz][0] : sizes[sz][1];
                        payload_of(oldp, on, (uint8_t)have);
                        bool is_old = lr == 0 && g == (uint32_t)have && n == on && memcmp(buf, oldp, n) == 0;
                        bool is_new = lr == 0 && g == newgen && n == newn && memcmp(buf, np, n) == 0;
                        CHECK(is_old || is_new);
                    }
                    CHECK(f.illegal_sets == 0);
                    /* and the store is usable afterwards: the next save succeeds and wins */
                    gl_slot_t s2; gl_slot_init(&s2, &fl, 0, 1, "TEST");
                    uint8_t p2[40]; payload_of(p2, 40, 77);
                    CHECK(gl_slot_save(&s2, p2, 40, newgen + 1) == 0);
                    CHECK(load(&s2, buf, &n, &g) == 0 && g == newgen + 1 && n == 40 && memcmp(buf, p2, 40) == 0);
                }
            }
        }
    }
    CHECK(total_cuts > 1000);
    printf("  power-cut cases: %ld cut points exercised\n", total_cuts);
}

/* Two cuts in a row (cut during the recovery save), then a clean save: generations never go back. */
static void test_double_power_cut(void) {
    fsim_t base; prepare(&base, 2, 64, 64, 5);
    uint8_t a[100], b[100], buf[GL_SLOT_MAX_PAYLOAD];
    payload_of(a, 100, 11); payload_of(b, 100, 12);
    long atoms = dry_atoms(&base, a, 100, 3);
    long pairs = 0;
    for (long c1 = 0; c1 <= atoms; c1 += 3) {
        fsim_t f1 = base; f1.rng = (uint32_t)c1 + 1; f1.budget = c1;
        gl_flash_t fl = fsim_ops(&f1);
        gl_slot_t s; gl_slot_init(&s, &fl, 0, 1, "TEST");
        (void)gl_slot_save(&s, a, 100, 3);
        fsim_power_on(&f1);
        uint32_t g1 = 0; size_t n1 = 0;
        int l1 = holds(&f1, &g1, &n1, buf);
        CHECK(l1 == 0 && (g1 == 2 || g1 == 3));
        long atoms2 = dry_atoms(&f1, b, 100, g1 + 1);
        for (long c2 = 0; c2 <= atoms2; c2 += 3) {
            fsim_t f2 = f1; f2.rng = (uint32_t)(c1 * 31 + c2); f2.budget = c2;
            gl_flash_t fl2 = fsim_ops(&f2);
            gl_slot_t s2; gl_slot_init(&s2, &fl2, 0, 1, "TEST");
            (void)gl_slot_save(&s2, b, 100, g1 + 1);
            uint32_t g2 = 0; size_t n2 = 0;
            int l2 = holds(&f2, &g2, &n2, buf);
            CHECK(l2 == 0 && g2 >= g1 && g2 <= g1 + 1);
            gl_slot_t s3; gl_slot_init(&s3, &fl2, 0, 1, "TEST");
            CHECK(gl_slot_save(&s3, a, 50, g2 + 1) == 0);
            pairs++;
        }
    }
    printf("  double-cut cases: %ld\n", pairs);
}

static void test_wear_is_balanced(void) {
    fsim_t f; fsim_init(&f, 3);
    gl_flash_t fl = fsim_ops(&f);
    gl_slot_t s; gl_slot_init(&s, &fl, 0, 1, "TEST");
    uint8_t p[64]; payload_of(p, 64, 1);
    for (uint32_t g = 1; g <= 1001; g++) CHECK(gl_slot_save(&s, p, 64, g) == 0);
    int d = (int)f.erase_count[0] - (int)f.erase_count[1];
    CHECK(d >= -1 && d <= 1);
    CHECK(f.erase_count[0] + f.erase_count[1] == 1001);
    CHECK(f.illegal_sets == 0);
    for (unsigned i = 2; i < FS_SECTORS; i++) CHECK(f.erase_count[i] == 0); /* other sectors untouched */
}

static void test_settings_codec(void) {
    gl_settings_t s, o;
    gl_settings_defaults(&s);
    s.dimming = 666; s.mapping_n = 5;
    for (int i = 0; i < 5; i++) s.mapping[i] = (uint8_t)(i + 1);
    uint8_t b[64];
    size_t n = gl_settings_encode(&s, b);
    CHECK(gl_settings_decode(b, n, &o) && o.dimming == 666 && o.mapping_n == 5 && o.mapping[4] == 5);
    /* a newer encoding with extra trailing bytes still decodes (unknown tail ignored) */
    b[n] = 0xAA; b[n + 1] = 0xBB;
    CHECK(gl_settings_decode(b, n + 2, &o) && o.dimming == 666);
    /* rejects: too short, out-of-range dimming, mapping longer than the data */
    CHECK(!gl_settings_decode(b, 3, &o));
    uint8_t bad[4] = {1, 0xE9, 0x03, 0}; /* dimming 1001 */
    CHECK(!gl_settings_decode(bad, 4, &o));
    uint8_t lie[5] = {1, 0, 0, 9, 1};
    CHECK(!gl_settings_decode(lie, 5, &o));
    /* a longer mapping than we know keeps only what fits */
    uint8_t big[4 + 40] = {1, 0, 0, 40};
    CHECK(gl_settings_decode(big, sizeof big, &o) && o.mapping_n == GL_SETTINGS_MAP);
}

/* ---- the device on top of the flash store ---- */
static gl_dev_t dev;
static int nev; static uint16_t evmsg[8]; static uint8_t evp[8][8];
static void emit(void *c, uint16_t msg, const uint8_t *p, size_t n) { (void)c; if (nev < 8) { evmsg[nev] = msg; memcpy(evp[nev], p, n > 8 ? 8 : n); nev++; } }

static void boot(fsim_t *f, gl_flashstore_t *fs, gl_flash_t *fl, uint32_t now) {
    gl_drivers_t d;
    gl_stub_drivers(&d);
    fsim_power_on(f);
    *fl = fsim_ops(f);
    gl_flashstore_init(fs, fl);
    gl_store_bind(&d.store, fs);
    nev = 0;
    gl_dev_init(&dev, &d, emit, NULL, now);
}

static void test_device_remembers_settings_and_survives_power_cuts(void) {
    fsim_t f; fsim_init(&f, 9);
    gl_flashstore_t fs; gl_flash_t fl;
    boot(&f, &fs, &fl, 0);
    CHECK(dev.dimming == 0 && !dev.store_fault);              /* blank flash: defaults, no fault */
    gl_dev_ring_input(&dev, 100, GL_RING_TAP);                /* STANDALONE: cycle dimming */
    CHECK(dev.dimming == 333);
    /* coalesced: nothing written yet, a power cut now loses only this last change */
    gl_dev_tick(&dev, 1000);
    CHECK(f.erase_count[2] + f.erase_count[3] == 0);
    boot(&f, &fs, &fl, 5000);
    CHECK(dev.dimming == 0);
    /* change again, wait the coalescing window, reboot: remembered */
    gl_dev_ring_input(&dev, 6000, GL_RING_TAP);
    gl_dev_tick(&dev, 6000 + GL_SETTINGS_COALESCE_MS - 1);
    CHECK(f.erase_count[2] + f.erase_count[3] == 0);
    gl_dev_tick(&dev, 6000 + GL_SETTINGS_COALESCE_MS);
    CHECK(f.erase_count[2] + f.erase_count[3] == 1);
    boot(&f, &fs, &fl, 9000);
    CHECK(dev.dimming == 333 && dev.persisted_dimming == 333);
    /* several quick changes are ONE write, using the final value */
    for (int i = 0; i < 3; i++) gl_dev_ring_input(&dev, 10000 + i * 100, GL_RING_TAP);
    gl_dev_tick(&dev, 10300 + GL_SETTINGS_COALESCE_MS);
    CHECK(f.erase_count[2] + f.erase_count[3] == 2);
    boot(&f, &fs, &fl, 20000);
    CHECK(dev.dimming == 0); /* 333 -> 666 -> 1000 -> 0 */
    /* explicit flush for power-down paths */
    gl_dev_ring_input(&dev, 21000, GL_RING_TAP);
    CHECK(gl_dev_flush(&dev) == 0);
    boot(&f, &fs, &fl, 22000);
    CHECK(dev.dimming == 333);

    /* power cut at every point of a settings write: afterwards dimming is the old or the new value, never garbage */
    fsim_t snap = f;
    gl_dev_ring_input(&dev, 23000, GL_RING_TAP); /* -> 666 */
    fsim_t probe = f;
    probe.used = 0;
    { gl_flashstore_t pfs; gl_flash_t pfl = fsim_ops(&probe); gl_flashstore_init(&pfs, &pfl); gl_store_t st; gl_store_bind(&st, &pfs); gl_settings_t ss; gl_settings_defaults(&ss); ss.dimming = 666; ss.mapping_n = GL_RING_KINDS; (void)st.save_settings(st.ctx, &ss); }
    long atoms = probe.used;
    for (long cut = 0; cut <= atoms; cut++) {
        f = snap; f.budget = cut; f.rng = (uint32_t)cut + 17;
        boot(&f, &fs, &fl, 24000);
        f.budget = cut;
        gl_dev_ring_input(&dev, 25000, GL_RING_TAP);
        (void)gl_dev_flush(&dev);
        boot(&f, &fs, &fl, 26000);
        CHECK(dev.dimming == 333 || dev.dimming == 666);
        CHECK(!dev.store_fault);
        CHECK(f.illegal_sets == 0);
    }
}

static void test_ring_mapping_persists(void) {
    fsim_t f; fsim_init(&f, 11);
    gl_flashstore_t fs; gl_flash_t fl;
    boot(&f, &fs, &fl, 0);
    CHECK(dev.mapping[GL_RING_TAP] == GL_ACT_CYCLE_DIMMING && dev.mapping[GL_RING_DOWN] == GL_ACT_NONE);
    CHECK(gl_dev_set_mapping(&dev, GL_RING_DOUBLE, GL_ACT_NONE) == 0 && gl_dev_set_mapping(&dev, GL_RING_UP, GL_ACT_SLEEP_WAKE) == 0);
    gl_dev_tick(&dev, 10000);
    boot(&f, &fs, &fl, 20000);
    CHECK(dev.mapping[GL_RING_DOUBLE] == GL_ACT_NONE && dev.mapping[GL_RING_UP] == GL_ACT_SLEEP_WAKE && dev.mapping[GL_RING_TAP] == GL_ACT_CYCLE_DIMMING);
    /* an older store that only knew 5 kinds keeps defaults for the new ones; an invalid action falls back to the default */
    gl_flashstore_t fs2; gl_flash_t fl2 = fsim_ops(&f); gl_flashstore_init(&fs2, &fl2);
    gl_store_t st; gl_store_bind(&st, &fs2);
    gl_settings_t old; gl_settings_defaults(&old);
    old.dimming = 333; old.mapping_n = 5; old.mapping[0] = GL_ACT_BRIGHTNESS_UP; old.mapping[1] = 99; /* 99: invalid */
    CHECK(st.save_settings(st.ctx, &old) == 0);
    boot(&f, &fs, &fl, 30000);
    CHECK(dev.mapping[0] == GL_ACT_BRIGHTNESS_UP && dev.mapping[1] == GL_ACT_TOGGLE_VIDEO && dev.mapping[GL_RING_UP] == GL_ACT_NONE && dev.dimming == 333);
}

static void test_device_calibration_survives_a_cut_and_reports_flash_errors(void) {
    fsim_t f; fsim_init(&f, 4);
    gl_flashstore_t fs; gl_flash_t fl;
    boot(&f, &fs, &fl, 0);
    uint8_t off[8] = {2, 0, 0, 0, 0xFE, 0xFF, 1, 0};
    gl_frame_t fr = {GL_KIND_REQUEST, GL_MSG_SET_EYE_OFFSETS, 1, 8, off};
    uint8_t resp[GL_MAX_PAYLOAD + 2]; size_t rn;
    gl_dev_handle(&dev, 10, &fr, resp, &rn);
    gl_frame_t save = {GL_KIND_REQUEST, GL_MSG_SAVE_CALIBRATION, 2, 0, NULL};
    gl_dev_handle(&dev, 20, &save, resp, &rn);
    CHECK(resp[0] == GL_ST_OK && dev.flash_calib.generation == 1);
    boot(&f, &fs, &fl, 100);
    CHECK(dev.ram_calib.valid && dev.ram_calib.left_x == 2 && dev.ram_calib.generation == 1);
    /* a second save cut at every point: the host sees FLASH error or OK, and after reboot we have gen 1 or 2, intact */
    fsim_t snap = f;
    uint8_t off2[8] = {9, 0, 0, 0, 0, 0, 0, 0};
    gl_frame_t fr2 = {GL_KIND_REQUEST, GL_MSG_SET_EYE_OFFSETS, 3, 8, off2};
    long cuts = 0;
    for (long cut = 0; cut < 400; cut++) {
        f = snap; f.rng = (uint32_t)cut + 3;
        boot(&f, &fs, &fl, 200);
        gl_dev_handle(&dev, 210, &fr2, resp, &rn);
        f.budget = cut; f.used = 0;
        gl_dev_handle(&dev, 220, &save, resp, &rn);
        bool cut_hit = f.dead;
        if (cut_hit) { cuts++; CHECK(resp[0] == GL_ST_FLASH); } else CHECK(resp[0] == GL_ST_OK);
        boot(&f, &fs, &fl, 300);
        CHECK(dev.ram_calib.valid);
        CHECK((dev.ram_calib.generation == 1 && dev.ram_calib.left_x == 2) || (dev.ram_calib.generation == 2 && dev.ram_calib.left_x == 9));
        if (!cut_hit) break;
    }
    CHECK(cuts > 10);
    /* both calibration sectors destroyed: defaults + one FAULT(5) event, not a crash */
    memset(f.mem, 0x5A, 2 * FS_SECTOR);
    boot(&f, &fs, &fl, 400);
    CHECK(!dev.ram_calib.valid && dev.store_fault);
    gl_dev_tick(&dev, 500);
    CHECK(nev == 1 && evmsg[0] == GL_EV_FAULT);
    gl_dev_tick(&dev, 600);
    CHECK(nev == 1); /* reported once */
}

static void test_device_settings_corruption_reports_fault_and_recovers(void) {
    fsim_t f; fsim_init(&f, 6);
    gl_flashstore_t fs; gl_flash_t fl;
    boot(&f, &fs, &fl, 0);
    gl_dev_ring_input(&dev, 10, GL_RING_TAP);
    CHECK(gl_dev_flush(&dev) == 0);
    memset(f.mem + 2 * FS_SECTOR, 0x00, FS_SECTOR);
    boot(&f, &fs, &fl, 100);
    CHECK(dev.dimming == 0 && dev.store_fault);                 /* defaults after corruption */
    gl_dev_tick(&dev, 200);
    CHECK(nev == 1 && evmsg[0] == GL_EV_FAULT);
    gl_dev_ring_input(&dev, 300, GL_RING_TAP);                  /* and it keeps working: the next save repairs */
    CHECK(gl_dev_flush(&dev) == 0);
    boot(&f, &fs, &fl, 400);
    CHECK(dev.dimming == 333 && !dev.store_fault);
}

int main(void) {
    test_basic();
    test_power_cut_at_every_point();
    test_double_power_cut();
    test_wear_is_balanced();
    test_settings_codec();
    test_device_remembers_settings_and_survives_power_cuts();
    test_ring_mapping_persists();
    test_device_calibration_survives_a_cut_and_reports_flash_errors();
    test_device_settings_corruption_reports_fault_and_recovers();
    printf("%d checks, %d failures\n", checks, failures);
    return failures ? 1 : 0;
}
