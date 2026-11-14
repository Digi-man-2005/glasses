/* Host-side tests for the portable firmware core. Cross-checks every codec against
 * protocol/vectors.json (generated header) so C and Rust cannot drift apart. */
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include "gl_button.h"
#include "gl_calib.h"
#include "gl_dev.h"
#include "gl_frame.h"
#include "rc_gesture.h"
#include "vectors_gen.h"

static int failures, checks;
#define CHECK(c) do { checks++; if (!(c)) { failures++; printf("FAIL %s:%d: %s\n", __FILE__, __LINE__, #c); } } while (0)

/* ---- helpers ---- */
typedef struct { uint16_t msg; uint8_t p[32]; size_t n; } ev_t;
static ev_t evs[16];
static int nev;
static void emit(void *c, uint16_t msg, const uint8_t *p, size_t n) {
    (void)c;
    if (nev < 16) { evs[nev].msg = msg; evs[nev].n = n; memcpy(evs[nev].p, p, n); nev++; }
}

static gl_dev_t dev;
static void fresh(void) {
    gl_drivers_t d;
    gl_stub_reset();
    gl_stub_drivers(&d);
    nev = 0;
    gl_dev_init(&dev, &d, emit, NULL, 0);
}

static uint8_t resp[GL_MAX_PAYLOAD + 2];
static size_t rlen;
static uint8_t req(uint32_t now, uint16_t msg, const uint8_t *p, size_t n) {
    gl_frame_t f = {GL_KIND_REQUEST, msg, 1, (uint16_t)n, p};
    gl_dev_handle(&dev, now, &f, resp, &rlen);
    return resp[0];
}
static uint8_t req16(uint32_t now, uint16_t msg, uint16_t v) { uint8_t b[2] = {(uint8_t)v, (uint8_t)(v >> 8)}; return req(now, msg, b, 2); }
static uint8_t req8(uint32_t now, uint16_t msg, uint8_t v) { return req(now, msg, &v, 1); }
static void claim(uint32_t now) { req16(now, GL_MSG_HOST_CLAIM, 800); }

static int wire_of(uint8_t kind, uint16_t msg, uint16_t seq, const uint8_t *p, size_t n, uint8_t *w) { return gl_frame_encode(kind, msg, seq, p, n, w, GL_MAX_WIRE); }
static int same(const uint8_t *a, size_t an, const uint8_t *b, size_t bn) { return an == bn && memcmp(a, b, an) == 0; }

/* ---- tests ---- */
static void test_crc_and_cobs(void) {
    CHECK(gl_crc16((const uint8_t *)"123456789", 9) == CRC16_CHECK);
    for (int i = 0; i < COBS_VECS_N; i++) {
        uint8_t enc[600], dec[600];
        size_t en = gl_cobs_encode(cobs_vecs[i].in_len ? cobs_vecs[i].in : (const uint8_t *)"", cobs_vecs[i].in_len, enc);
        CHECK(same(enc, en, cobs_vecs[i].enc, cobs_vecs[i].enc_len));
        int dn = gl_cobs_decode(enc, en, dec, sizeof dec);
        CHECK(dn == (int)cobs_vecs[i].in_len && memcmp(dec, cobs_vecs[i].in, (size_t)dn) == 0);
    }
    /* round trip edge lengths and fills */
    static const size_t lens[] = {0, 1, 2, 253, 254, 255, 256, 508, 509};
    static const uint8_t fills[] = {0, 1, 0xFF};
    for (size_t li = 0; li < sizeof lens / sizeof *lens; li++)
        for (size_t fi = 0; fi < 3; fi++) {
            uint8_t in[600], enc[700], dec[700];
            memset(in, fills[fi], lens[li]);
            size_t en = gl_cobs_encode(in, lens[li], enc);
            int z = 0;
            for (size_t i = 0; i < en; i++) z += enc[i] == 0;
            int dn = gl_cobs_decode(enc, en, dec, sizeof dec);
            CHECK(z == 0 && dn == (int)lens[li] && memcmp(in, dec, lens[li]) == 0);
        }
    uint8_t bad[] = {5, 1, 2}; /* code runs past end */
    uint8_t out[8];
    CHECK(gl_cobs_decode(bad, 3, out, sizeof out) < 0);
}

static void test_request_vectors(void) {
    for (int i = 0; i < REQ_FRAMES_N; i++) {
        gl_rx_t rx;
        gl_rx_init(&rx);
        gl_frame_t f;
        gl_rx_result_t r = GL_RX_NONE;
        for (size_t k = 0; k < req_frames[i].len; k++) r = gl_rx_push(&rx, req_frames[i].data[k], &f);
        CHECK(r == GL_RX_FRAME);
        CHECK(f.kind == GL_KIND_REQUEST);
        uint8_t w[GL_MAX_WIRE];
        int wn = wire_of(f.kind, f.msg, f.seq, f.payload, f.len, w);
        CHECK(wn > 0 && same(w, (size_t)wn, req_frames[i].data, req_frames[i].len)); /* byte-exact re-encode */
        /* the Rust-encoded request is accepted by the C dispatcher */
        fresh();
        CHECK(req_frames[i].len > 0);
        gl_dev_handle(&dev, 100, &f, resp, &rlen);
        if (resp[0] != GL_ST_OK) printf("  request vector %s -> status %u\n", req_frames[i].name, resp[0]);
        CHECK(resp[0] == GL_ST_OK);
    }
}

static void test_corrupt_and_resync(void) {
    for (int i = 0; i < BAD_FRAMES_N; i++) {
        gl_rx_t rx;
        gl_rx_init(&rx);
        gl_frame_t f;
        int bad = 0, good = 0;
        for (size_t k = 0; k < bad_frames[i].len; k++) {
            gl_rx_result_t r = gl_rx_push(&rx, bad_frames[i].data[k], &f);
            bad += r == GL_RX_BAD;
            good += r == GL_RX_FRAME;
        }
        if (bad_frames[i].data[bad_frames[i].len - 1] != 0) { /* vector has no delimiter */
            gl_rx_result_t r = gl_rx_push(&rx, 0, &f);
            bad += r == GL_RX_BAD;
            good += r == GL_RX_FRAME;
        }
        CHECK(bad == 1 && good == 0);
        CHECK(rx.bad_frames == 1);
    }
    /* garbage, then two good frames: both decoded, garbage counted */
    gl_rx_t rx;
    gl_rx_init(&rx);
    gl_frame_t f;
    int got = 0;
    uint8_t junk[] = {0xAA, 0xBB, 0x00, 0x05, 0x00};
    for (size_t i = 0; i < sizeof junk; i++) if (gl_rx_push(&rx, junk[i], &f) == GL_RX_FRAME) got++;
    for (int rep = 0; rep < 2; rep++)
        for (size_t k = 0; k < req_frames[0].len; k++) if (gl_rx_push(&rx, req_frames[0].data[k], &f) == GL_RX_FRAME) got++;
    CHECK(got == 2 && rx.bad_frames == 2);
    /* oversize payload refused */
    uint8_t big[GL_MAX_PAYLOAD + 1] = {0}, w[GL_MAX_WIRE + 8];
    CHECK(gl_frame_encode(GL_KIND_REQUEST, 1, 1, big, sizeof big, w, sizeof w) < 0);
}

static void test_response_and_event_bytes_match_rust(void) {
    /* GET_INFO */
    fresh();
    strcpy(dev.serial, "GL-0001A2B3");
    strcpy(dev.panel_type, "STUB");
    dev.fw[0] = 0; dev.fw[1] = 1; dev.fw[2] = 2;
    dev.hw_revision = 3;
    dev.caps = 1 | (1 << 1) | (1 << 6);
    dev.mode = GL_MODE_WORK; dev.brightness_req = 600; dev.dimming = 100; dev.panel_on = true; dev.imu_enabled = false;
    dev.temp_x10 = 312; dev.video_setting = GL_VF_AUTO; dev.video_detected = 2; dev.host_owned = true; dev.lease_expires = 0x7FFFFFFFu; dev.ring_connected = false;
    dev.rx_bad_frames = 4; dev.reset_reason = 1; dev.start_ms = 0;
    req(123456, GL_MSG_GET_INFO, NULL, 0);
    uint8_t w[GL_MAX_WIRE];
    int wn = wire_of(GL_KIND_RESPONSE, GL_MSG_GET_INFO, 1, resp, rlen, w);
    CHECK(wn > 0 && same(w, (size_t)wn, resp_frames[0].data, resp_frames[0].len));

    /* PING */
    fresh();
    uint8_t nonce[4] = {5, 0, 0, 0};
    dev.start_ms = 0;
    req(9, GL_MSG_PING, nonce, 4);
    wn = wire_of(GL_KIND_RESPONSE, GL_MSG_PING, 1, resp, rlen, w);
    CHECK(wn > 0 && same(w, (size_t)wn, resp_frames[1].data, resp_frames[1].len));

    /* GET_CALIBRATION with the vector blob loaded */
    fresh();
    CHECK(req(0, GL_MSG_SET_CALIBRATION, calib_blob, CALIB_BLOB_LEN) == GL_ST_OK);
    req(0, GL_MSG_GET_CALIBRATION, NULL, 0);
    wn = wire_of(GL_KIND_RESPONSE, GL_MSG_GET_CALIBRATION, 1, resp, rlen, w);
    CHECK(wn > 0 && same(w, (size_t)wn, resp_frames[2].data, resp_frames[2].len));

    /* events: ring tap @1000, thermal 48.0C cap 800, video SBS 3840x1080@90 */
    fresh(); claim(900); nev = 0;
    gl_dev_ring_input(&dev, 1000, GL_RING_TAP);
    CHECK(nev == 1);
    wn = wire_of(GL_KIND_EVENT, evs[0].msg, 1, evs[0].p, evs[0].n, w);
    CHECK(same(w, (size_t)wn, evt_frames[0].data, evt_frames[0].len));
    fresh(); dev.thermal_step_ms = 0; dev.temp_x10 = 480; nev = 0;
    dev.drv.temp.read_temp_x10 = NULL;
    gl_dev_tick(&dev, 1); gl_dev_tick(&dev, 2);
    CHECK(nev == 2);
    wn = wire_of(GL_KIND_EVENT, evs[1].msg, 1, evs[1].p, evs[1].n, w);
    CHECK(same(w, (size_t)wn, evt_frames[1].data, evt_frames[1].len));
    fresh(); nev = 0;
    gl_dev_video_changed(&dev, 2, 3840, 1080, 90);
    wn = wire_of(GL_KIND_EVENT, evs[0].msg, 1, evs[0].p, evs[0].n, w);
    CHECK(same(w, (size_t)wn, evt_frames[2].data, evt_frames[2].len));
}

static void test_calibration(void) {
    gl_calib_t c;
    CHECK(gl_calib_decode(calib_blob, CALIB_BLOB_LEN, &c));
    CHECK(c.valid && c.generation == 7 && c.left_x == -3 && c.left_y == 2 && c.right_x == 4 && c.right_y == -1 && c.ipd_mm_x10 == 630);
    CHECK(c.curve_n == 3 && strcmp(c.note, "fitted") == 0);
    uint8_t out[256];
    CHECK(same(out, gl_calib_encode(&c, out), calib_blob, CALIB_BLOB_LEN));
    CHECK(gl_calib_dim_output(&c, 0) == 0 && gl_calib_dim_output(&c, 250) == 210 && gl_calib_dim_output(&c, 500) == 420);
    CHECK(gl_calib_dim_output(&c, 750) == 710 && gl_calib_dim_output(&c, 1000) == 1000 && gl_calib_dim_output(&c, 5000) == 1000);
    /* bad blobs */
    uint8_t bad[CALIB_BLOB_LEN];
    memcpy(bad, calib_blob, CALIB_BLOB_LEN);
    bad[0] = 2;
    CHECK(!gl_calib_decode(bad, CALIB_BLOB_LEN, &c));
    CHECK(!gl_calib_decode(calib_blob, 5, &c));
    CHECK(!gl_calib_decode(calib_blob, CALIB_BLOB_LEN - 1, &c));
    gl_calib_t t;
    gl_calib_decode(calib_blob, CALIB_BLOB_LEN, &t);
    t.left_x = 201; CHECK(!gl_calib_validate(&t));
    gl_calib_decode(calib_blob, CALIB_BLOB_LEN, &t);
    t.curve_in[1] = 0; CHECK(!gl_calib_validate(&t));
    gl_calib_defaults(&t);
    CHECK(gl_calib_validate(&t) && gl_calib_dim_output(&t, 333) == 333);
}

static void test_flash_records(void) {
    gl_calib_t a, b, out;
    gl_calib_decode(calib_blob, CALIB_BLOB_LEN, &a);
    b = a; b.generation = 8; b.left_x = 9;
    uint8_t ra[300], rb[300];
    size_t na = gl_calib_record_encode(&a, ra), nb = gl_calib_record_encode(&b, rb);
    CHECK(gl_calib_record_decode(ra, na, &out) && out.generation == 7);
    CHECK(gl_calib_pick(ra, na, rb, nb, &out) == 1 && out.generation == 8 && out.left_x == 9);
    CHECK(gl_calib_pick(rb, nb, ra, na, &out) == 0 && out.generation == 8);
    /* power loss mid-write: newer sector corrupt -> previous record survives */
    rb[nb / 2] ^= 0x10;
    CHECK(gl_calib_pick(ra, na, rb, nb, &out) == 0 && out.generation == 7);
    /* both corrupt / erased flash */
    ra[3] ^= 1;
    CHECK(gl_calib_pick(ra, na, rb, nb, &out) < 0);
    uint8_t erased[64];
    memset(erased, 0xFF, sizeof erased);
    CHECK(gl_calib_pick(erased, sizeof erased, erased, sizeof erased, &out) < 0);
    CHECK(gl_crc32((const uint8_t *)"123456789", 9) == 0xCBF43926u);
}

static void test_ownership(void) {
    fresh();
    CHECK(!dev.host_owned && dev.mode == GL_MODE_GAME && dev.video_setting == GL_VF_AUTO);
    gl_dev_ring_input(&dev, 10, GL_RING_TAP); /* standalone: acts, no event */
    CHECK(nev == 0 && dev.dimming == 333);
    claim(20);
    gl_dev_ring_input(&dev, 30, GL_RING_TAP); /* hosted: forwards, does not act */
    CHECK(nev == 1 && evs[0].msg == GL_EV_RING && evs[0].p[0] == GL_RING_TAP && dev.dimming == 333);
    nev = 0;
    gl_dev_button_input(&dev, 40, GL_BTN_CLICK);
    CHECK(nev == 1 && evs[0].msg == GL_EV_BUTTON && dev.dimming == 333);
    fresh();
    gl_dev_button_input(&dev, 5, GL_BTN_CLICK);
    CHECK(nev == 0 && dev.dimming == 333);
    gl_dev_button_input(&dev, 5, GL_BTN_PRESS); /* raw press/release are not gestures */
    CHECK(dev.dimming == 333);
}

static void test_lease(void) {
    fresh();
    claim(0);
    req8(1, GL_MSG_SET_MODE, GL_MODE_WORK);
    req16(1, GL_MSG_SET_DIMMING, 100);
    req8(1, GL_MSG_SET_VIDEO_FORMAT, GL_VF_SBS);
    gl_dev_tick(&dev, 799);
    CHECK(dev.host_owned);
    uint8_t n[4] = {1, 0, 0, 0};
    req(500, GL_MSG_PING, n, 4); /* renews to 1300 */
    gl_dev_tick(&dev, 1000);
    CHECK(dev.host_owned);
    gl_dev_tick(&dev, 1400);
    CHECK(!dev.host_owned && dev.mode == GL_MODE_GAME && dev.video_setting == GL_VF_AUTO);
    CHECK(dev.dimming == 0); /* WORK dimming not remembered as the standalone level */
    gl_dev_ring_input(&dev, 4000, GL_RING_DOUBLE);
    CHECK(dev.video_setting == GL_VF_SBS);
    fresh(); claim(0);
    req16(1, GL_MSG_HOST_CLAIM, 0);
    CHECK(!dev.host_owned);
    /* tick counter wraparound near UINT32_MAX */
    fresh();
    req16(0xFFFFFF00u, GL_MSG_HOST_CLAIM, 2000);
    gl_dev_tick(&dev, 0xFFFFFF10u);
    CHECK(dev.host_owned);
    gl_dev_tick(&dev, 0xFFFFFF00u + 2100u);
    CHECK(!dev.host_owned);
}

static void test_standalone_mapping(void) {
    fresh();
    static const uint16_t want[] = {333, 666, 1000, 0};
    for (int i = 0; i < 4; i++) { gl_dev_ring_input(&dev, 0, GL_RING_TAP); CHECK(dev.dimming == want[i]); }
    gl_dev_ring_input(&dev, 0, GL_RING_NEXT);
    CHECK(gl_dev_applied_brightness(&dev) == 900);
    gl_dev_ring_input(&dev, 0, GL_RING_PREV); gl_dev_ring_input(&dev, 0, GL_RING_PREV);
    CHECK(gl_dev_applied_brightness(&dev) == 700);
    gl_dev_ring_input(&dev, 0, GL_RING_LONG); CHECK(!dev.panel_on);
    gl_dev_ring_input(&dev, 0, GL_RING_LONG); CHECK(dev.panel_on);
    gl_dev_ring_input(&dev, 0, GL_RING_DOUBLE); CHECK(dev.video_setting == GL_VF_SBS);
    gl_dev_ring_input(&dev, 0, GL_RING_DOUBLE); CHECK(dev.video_setting == GL_VF_2D);
    gl_dev_ring_input(&dev, 0, 99); /* unknown kind ignored */
    for (int i = 0; i < 20; i++) gl_dev_ring_input(&dev, 0, GL_RING_PREV);
    CHECK(gl_dev_applied_brightness(&dev) == 0);
    /* remembered dimming across a hosted session */
    fresh();
    gl_dev_ring_input(&dev, 0, GL_RING_TAP); gl_dev_ring_input(&dev, 0, GL_RING_TAP);
    claim(0); req8(1, GL_MSG_SET_MODE, GL_MODE_WORK); req16(1, GL_MSG_SET_DIMMING, 0);
    req16(2, GL_MSG_HOST_CLAIM, 0);
    CHECK(dev.dimming == 666);
}

static void test_thermal(void) {
    fresh();
    dev.thermal_step_ms = 100;
    dev.drv.temp.read_temp_x10 = NULL;
    dev.temp_x10 = 500;
    gl_dev_tick(&dev, 0);
    CHECK(nev == 1 && evs[0].p[2] == GL_TH_REDUCED && gl_dev_applied_brightness(&dev) == 800 && dev.cap_permille == 900);
    gl_dev_tick(&dev, 50);
    CHECK(nev == 1); /* step interval respected */
    for (uint32_t t = 100; t <= 1000; t += 100) gl_dev_tick(&dev, t);
    CHECK(dev.cap_permille == 200);
    CHECK(req16(2000, GL_MSG_SET_BRIGHTNESS, 1000) == GL_ST_OK && resp[1] == 200 && resp[2] == 0); /* clamped, not an error */
    dev.temp_x10 = 430; nev = 0;
    gl_dev_tick(&dev, 3000);
    CHECK(nev == 0); /* inside hysteresis */
    dev.temp_x10 = 400;
    gl_dev_tick(&dev, 3100);
    CHECK(nev == 1 && evs[0].p[2] == GL_TH_CLEAR && dev.cap_permille == 1000);
    /* unavailable sensor never throttles */
    fresh(); dev.drv.temp.read_temp_x10 = NULL; dev.temp_x10 = GL_TEMP_UNAVAILABLE; gl_dev_tick(&dev, 0);
    CHECK(nev == 0 && dev.cap_permille == 1000);
}

static void test_command_errors(void) {
    fresh();
    CHECK(req(0, 0x0999, NULL, 0) == GL_ST_UNKNOWN_MSG && rlen == 1);
    CHECK(req(0, GL_MSG_SET_MODE, NULL, 0) == GL_ST_BAD_LENGTH);
    CHECK(req8(0, GL_MSG_SET_MODE, 9) == GL_ST_BAD_ARG);
    CHECK(req16(0, GL_MSG_SET_DIMMING, 1001) == GL_ST_BAD_ARG);
    CHECK(req16(0, GL_MSG_SET_BRIGHTNESS, 1001) == GL_ST_BAD_ARG);
    CHECK(req8(0, GL_MSG_SET_VIDEO_FORMAT, 3) == GL_ST_BAD_ARG);
    uint8_t off[8] = {0xC9, 0, 0, 0, 0, 0, 0, 0}; /* left_x = 201 */
    CHECK(req(0, GL_MSG_SET_EYE_OFFSETS, off, 8) == GL_ST_BAD_ARG && dev.ram_calib.left_x == 0);
    uint8_t junk[5] = {1, 2, 3, 4, 5};
    CHECK(req(0, GL_MSG_SET_CALIBRATION, junk, 5) == GL_ST_BAD_ARG);
    uint8_t one = 1;
    CHECK(req(0, GL_MSG_GET_INFO, &one, 1) == GL_ST_BAD_LENGTH);
}

static void test_calibration_persistence(void) {
    fresh();
    uint8_t off[8] = {2, 0, 0, 0, 0xFE, 0xFF, 1, 0};
    CHECK(req(0, GL_MSG_SET_EYE_OFFSETS, off, 8) == GL_ST_OK);
    CHECK(dev.flash_calib.generation == 0);
    CHECK(req(0, GL_MSG_SAVE_CALIBRATION, NULL, 0) == GL_ST_OK);
    CHECK(dev.flash_calib.generation == 1 && dev.flash_calib.valid && dev.flash_calib.right_x == -2);
    /* reboot: new dev instance loads it from the (stub) store */
    gl_drivers_t d; gl_stub_drivers(&d);
    gl_dev_t d2;
    gl_dev_init(&d2, &d, emit, NULL, 0);
    CHECK(d2.ram_calib.valid && d2.ram_calib.left_x == 2 && d2.ram_calib.generation == 1);
}

/* Run a press/release script through the classifier; returns the first event and when. */
static int btn_run(const uint32_t *edges, int n_edges, uint32_t until, int *count) {
    gl_button_t b;
    gl_button_init(&b);
    int first = -1, e = 0;
    bool level = false;
    *count = 0;
    for (uint32_t t = 0; t <= until; t++) {
        while (e < n_edges && edges[e] == t) { level = !level; e++; }
        int r = gl_button_update(&b, t, level);
        if (r >= 0) { if (first < 0) first = r; (*count)++; }
    }
    return first;
}

static void test_button(void) {
    int n;
    uint32_t click[] = {100, 180};
    CHECK(btn_run(click, 2, 1000, &n) == GL_BTN_CLICK && n == 1);
    uint32_t dbl[] = {100, 180, 300, 380};
    CHECK(btn_run(dbl, 4, 1500, &n) == GL_BTN_DOUBLE && n == 1);
    uint32_t lng[] = {100, 1500};
    CHECK(btn_run(lng, 2, 2000, &n) == GL_BTN_LONG && n == 1); /* fires once, release is silent */
    uint32_t slow[] = {100, 180, 700, 780}; /* second press after the window: two clicks */
    CHECK(btn_run(slow, 4, 2000, &n) == GL_BTN_CLICK && n == 2);
    uint32_t dbl_long[] = {100, 180, 300, 1500}; /* click then hold: long, no double */
    CHECK(btn_run(dbl_long, 4, 2500, &n) == GL_BTN_LONG && n == 1);
    uint32_t bounce[] = {100, 105, 110, 115, 120, 200}; /* contact bounce shorter than debounce */
    CHECK(btn_run(bounce, 6, 1000, &n) == GL_BTN_CLICK && n == 1);
    uint32_t glitch[] = {100, 105};
    CHECK(btn_run(glitch, 2, 1000, &n) < 0 && n == 0); /* 5 ms glitch is not a press */
}

static void test_handover(void) {
    /* leases are clamped: a 60 s request becomes 800 ms */
    fresh(); req16(0, GL_MSG_HOST_CLAIM, 60000);
    CHECK(dev.host_owned && dev.lease_ms == GL_LEASE_MAX_MS && dev.lease_expires == GL_LEASE_MAX_MS);
    /* a late PING does not revive an expired lease */
    uint8_t nonce[4] = {1, 0, 0, 0};
    req(GL_LEASE_MAX_MS + 5, GL_MSG_PING, nonce, 4);
    CHECK(!dev.host_owned);
    /* a timely PING renews it */
    fresh(); req16(0, GL_MSG_HOST_CLAIM, 800);
    req(700, GL_MSG_PING, nonce, 4);
    gl_dev_tick(&dev, 1400);
    CHECK(dev.host_owned);
    gl_dev_tick(&dev, 1500);
    CHECK(!dev.host_owned);
    /* USB unplug/suspend: immediate, with STANDALONE defaults restored */
    fresh(); claim(0);
    req8(1, GL_MSG_SET_MODE, GL_MODE_WORK);
    gl_dev_host_lost(&dev, 5);
    CHECK(!dev.host_owned && dev.mode == GL_MODE_GAME && dev.video_setting == GL_VF_AUTO);
    /* for a ring event at EVERY millisecond around expiry: forwarded XOR acted, decided by the lease alone */
    int wrong = 0;
    for (uint32_t t = 0; t < 1000; t++) {
        fresh(); req16(0, GL_MSG_HOST_CLAIM, 800);
        nev = 0;
        uint16_t before = dev.dimming;
        gl_dev_ring_input(&dev, t, GL_RING_TAP);
        int forwarded = nev, acted = dev.dimming != before;
        if (forwarded + acted != 1 || (forwarded == 1) != (t < 800)) wrong++;
    }
    CHECK(wrong == 0);
    /* same for the button path */
    wrong = 0;
    for (uint32_t t = 700; t < 900; t++) {
        fresh(); req16(0, GL_MSG_HOST_CLAIM, 800);
        nev = 0;
        uint16_t before = dev.dimming;
        gl_dev_button_input(&dev, t, GL_BTN_CLICK);
        int forwarded = nev, acted = dev.dimming != before;
        if (forwarded + acted != 1 || (forwarded == 1) != (t < 800)) wrong++;
    }
    CHECK(wrong == 0);
    /* takeover latency from the last sign of life with the firmware's 50 ms tick: < 1 s */
    fresh(); req16(0, GL_MSG_HOST_CLAIM, 800);
    uint32_t t = 0;
    while (dev.host_owned && t < 2000) { t += 50; gl_dev_tick(&dev, t); }
    CHECK(!dev.host_owned && t <= 850);
}

/* ---- boot: ordering and budget with instrumented drivers and a fake clock ---- */
static uint32_t fake_t;
static char order[16]; static int ord_n;
static uint16_t dim_at_power_on, bri_at_power_on;
static uint32_t lat_panel = 1000, lat_bridge = 300, lat_dim = 5, lat_bri = 5;
static int b_power(void *c, bool on) { (void)c; if (on) { fake_t += lat_panel; order[ord_n++] = 'P'; } return 0; }
static int b_bri(void *c, uint16_t v) { (void)c; fake_t += lat_bri; bri_at_power_on = v; order[ord_n++] = 'B'; return 0; }
static int b_dim(void *c, uint16_t v) { (void)c; fake_t += lat_dim; dim_at_power_on = v; order[ord_n++] = 'D'; return 0; }
static int b_vf(void *c, uint8_t f) { (void)c; fake_t += lat_bridge; order[ord_n++] = f == GL_VF_AUTO ? 'V' : 'v'; return 0; }
static uint32_t fake_now(void *c) { (void)c; return fake_t; }

static void test_boot(void) {
    gl_drivers_t d; gl_stub_drivers(&d);
    d.panel.set_power = b_power; d.panel.set_brightness = b_bri; d.dimming.set_level = b_dim; d.bridge.set_video_format = b_vf;
    /* remembered dimming comes from the store */
    gl_settings_t st; gl_settings_defaults(&st); st.dimming = 666; st.mapping_n = 0;
    gl_stub_reset();
    gl_drivers_t sd; gl_stub_drivers(&sd);
    sd.store.save_settings(sd.store.ctx, &st);
    d.store = sd.store;
    fake_t = 0; ord_n = 0;
    gl_dev_init(&dev, &d, emit, NULL, 0);
    uint32_t took = gl_dev_start(&dev, fake_now, NULL);
    order[ord_n] = 0;
    /* dimming and brightness are applied BEFORE the panel powers on, then video goes to auto; nothing waits for a host */
    CHECK(strcmp(order, "DBDBPV") == 0); /* init: D B (panel dark); start: D B, then P, then V */
    CHECK(dim_at_power_on == 666 && dev.dimming == 666 && dev.persisted_dimming == 666);
    CHECK(!dev.host_owned && dev.mode == GL_MODE_GAME && dev.video_setting == GL_VF_AUTO && dev.panel_on);
    CHECK(took == 5 + 5 + 1000 + 300);
    CHECK(dev.boot_ready_ms == fake_t);
    /* the budget: ROM+bootloader estimate + app side (here: slow-ish drivers) must stay within 3 s */
    CHECK(GL_BOOT_ROM_ESTIMATE_MS + dev.boot_ready_ms <= GL_BOOT_BUDGET_MS);
    /* and a driver set that is too slow for the budget is caught by the same check */
    lat_panel = 2500; fake_t = 0; ord_n = 0;
    gl_dev_init(&dev, &d, emit, NULL, 0);
    gl_dev_start(&dev, fake_now, NULL);
    CHECK(GL_BOOT_ROM_ESTIMATE_MS + dev.boot_ready_ms > GL_BOOT_BUDGET_MS);
    lat_panel = 1000;
}

/* ---- ring events: sequence, mapping, the immediate-press rule ---- */
static rc_event_t rev(uint8_t seq, rc_ev_t k, uint32_t t) { rc_event_t e = {seq, (uint8_t)k, t, 0}; return e; }

/* Run a button timeline through the recogniser and into the device; returns the time of each dimming change. */
static int run_ring_timeline(const uint32_t (*edges)[2], int n_edges, uint32_t until, uint32_t *change_at, int max_changes) {
    rc_config_t cfg; rc_config_defaults(&cfg);
    rc_gesture_t g; rc_gesture_init(&g, &cfg);
    bool level = false; uint8_t seq = 0; int changes = 0; uint16_t last = dev.dimming;
    for (uint32_t t = 0; t <= until; t++) {
        for (int k = 0; k < n_edges; k++) if (edges[k][0] == t) level = edges[k][1] != 0;
        rc_ev_t ev[RC_GESTURE_MAX_EVENTS];
        int n = rc_gesture_update(&g, t, level, ev);
        for (int j = 0; j < n; j++) {
            rc_event_t e = rev(seq++, ev[j], t);
            gl_dev_ring_event(&dev, t, &e);
        }
        if (dev.dimming != last) { if (changes < max_changes) change_at[changes] = t; changes++; last = dev.dimming; }
    }
    return changes;
}

static void test_ring_events(void) {
    uint32_t at[8];
    const uint32_t single[][2] = {{100, 1}, {200, 0}};
    const uint32_t dbl[][2] = {{100, 1}, {160, 0}, {250, 1}, {310, 0}};
    const uint32_t lng[][2] = {{100, 1}, {1000, 0}};

    /* defaults: double + long are bound, so a single press waits for classification (no early action) */
    fresh();
    CHECK(run_ring_timeline(single, 2, 1000, at, 8) == 1 && at[0] >= 200 + 300);
    fresh();
    CHECK(run_ring_timeline(dbl, 4, 1000, at, 8) == 0); /* double press = toggle video, no dimming change */
    CHECK(dev.video_setting == GL_VF_SBS || dev.video_setting == GL_VF_2D);

    /* long press unbound but double bound: still waits (the double press needs the window) */
    fresh(); dev.mapping[GL_RING_LONG] = GL_ACT_NONE;
    CHECK(run_ring_timeline(single, 2, 1000, at, 8) == 1 && at[0] >= 500);

    /* nothing on double press or long press: the single press runs IMMEDIATELY on press-down, once */
    fresh(); dev.mapping[GL_RING_DOUBLE] = GL_ACT_NONE; dev.mapping[GL_RING_LONG] = GL_ACT_NONE;
    CHECK(run_ring_timeline(single, 2, 1000, at, 8) == 1 && at[0] >= 100 && at[0] <= 130);
    CHECK(!dev.tap_fired_on_down); /* the classified press consumed the flag */
    /* two quick presses are two actions (one per press-down), the DOUBLE_PRESS itself is not bound */
    fresh(); dev.mapping[GL_RING_DOUBLE] = GL_ACT_NONE; dev.mapping[GL_RING_LONG] = GL_ACT_NONE;
    CHECK(run_ring_timeline(dbl, 4, 1000, at, 8) == 2);
    CHECK(!dev.tap_fired_on_down);
    /* a held button runs the action once on press-down; long press / release are unbound and do nothing */
    fresh(); dev.mapping[GL_RING_DOUBLE] = GL_ACT_NONE; dev.mapping[GL_RING_LONG] = GL_ACT_NONE;
    CHECK(run_ring_timeline(lng, 2, 1500, at, 8) == 1);

    /* sequence numbers: a replayed event is dropped, a new link starts clean */
    fresh();
    rc_event_t e = rev(7, RC_EV_PRESS, 1000);
    gl_dev_ring_event(&dev, 1000, &e);
    CHECK(dev.dimming == 333);
    gl_dev_ring_event(&dev, 1001, &e); /* replay after reconnect */
    CHECK(dev.dimming == 333);
    e = rev(9, RC_EV_PRESS, 1500); /* seq 8 was lost */
    gl_dev_ring_event(&dev, 1500, &e);
    CHECK(dev.dimming == 666 && dev.ring_seq.lost == 1);
    gl_dev_ring_link_reset(&dev);
    e = rev(9, RC_EV_PRESS, 2000);
    gl_dev_ring_event(&dev, 2000, &e);
    CHECK(dev.dimming == 1000);
    rc_event_t bad = {0, 99, 0, 0};
    gl_dev_ring_event(&dev, 2100, &bad);
    CHECK(dev.dimming == 1000);

    /* swipes and release kinds through the mapping */
    fresh(); dev.brightness_req = 500;
    e = rev(0, RC_EV_SWIPE_UP, 10); gl_dev_ring_event(&dev, 10, &e);
    CHECK(dev.brightness_req == 600);
    e = rev(1, RC_EV_SWIPE_DOWN, 20); gl_dev_ring_event(&dev, 20, &e);
    CHECK(dev.brightness_req == 500);
    CHECK(gl_dev_set_mapping(&dev, GL_RING_LONG_RELEASE, GL_ACT_SLEEP_WAKE) == 0);
    e = rev(2, RC_EV_LONG_PRESS_RELEASE, 30); gl_dev_ring_event(&dev, 30, &e);
    CHECK(!dev.panel_on);
    CHECK(gl_dev_set_mapping(&dev, 8, GL_ACT_NONE) < 0 && gl_dev_set_mapping(&dev, 0, 99) < 0);

    /* HOSTED: every kind is forwarded with its glasses kind, nothing is acted on, replays still dropped */
    fresh(); claim(0); nev = 0;
    for (int k = 0; k < RC_EV_COUNT; k++) { e = rev((uint8_t)k, (rc_ev_t)k, 100 + (uint32_t)k); gl_dev_ring_event(&dev, 100 + (uint32_t)k, &e); }
    CHECK(nev == RC_EV_COUNT && dev.dimming == 0 && dev.panel_on);
    for (int k = 0; k < RC_EV_COUNT; k++) CHECK(evs[k].msg == GL_EV_RING && evs[k].p[0] == rc_to_glasses_kind((rc_ev_t)k));
    nev = 0;
    e = rev(7, RC_EV_PRESS_UP, 120); gl_dev_ring_event(&dev, 120, &e); /* replay of seq 7 */
    CHECK(nev == 0);
}

static void test_thermal_shutdown(void) {
    fresh(); dev.thermal_step_ms = 100; dev.drv.temp.read_temp_x10 = NULL; nev = 0;
    /* hot but below the hard limit: the normal stepping, no shutdown */
    dev.temp_x10 = 540;
    gl_dev_tick(&dev, 1000);
    CHECK(dev.panel_on && !dev.thermal_shutdown && dev.cap_permille == 900 && nev == 1 && evs[0].p[2] == GL_TH_REDUCED);
    /* above limit + 10 C: the panel goes off, once, at minimum brightness */
    nev = 0; dev.temp_x10 = 551;
    gl_dev_tick(&dev, 1100);
    CHECK(dev.thermal_shutdown && !dev.panel_on && dev.cap_permille == 200 && nev == 1 && evs[0].p[2] == GL_TH_SHUTDOWN);
    gl_dev_tick(&dev, 1200);
    CHECK(nev == 1); /* reported once */
    /* the user cannot switch it on: request refused, sleep/wake ignored, a host release does not wake it */
    CHECK(req8(1300, GL_MSG_SET_PANEL_POWER, 1) == GL_ST_THERMAL && !dev.panel_on);
    CHECK(req8(1300, GL_MSG_SET_PANEL_POWER, 0) == GL_ST_OK);
    gl_dev_ring_input(&dev, 1300, GL_RING_LONG);
    CHECK(!dev.panel_on);
    claim(1400); req16(1400, GL_MSG_HOST_CLAIM, 0);
    CHECK(!dev.panel_on && dev.thermal_shutdown);
    /* cooling to just under the limit is not enough: it must be 5 C below */
    nev = 0; dev.temp_x10 = 410;
    gl_dev_tick(&dev, 2000);
    CHECK(dev.thermal_shutdown && nev == 0);
    dev.temp_x10 = 400;
    gl_dev_tick(&dev, 2100);
    CHECK(!dev.thermal_shutdown && dev.panel_on && dev.cap_permille == 200 && nev == 1 && evs[0].p[2] == GL_TH_CRITICAL);
    /* then back up in steps, never straight to full; Clear only at the top */
    uint32_t t = 2100; int steps = 0;
    nev = 0;
    while (dev.cap_permille < 1000 && t < 20000) { t += 100; gl_dev_tick(&dev, t); steps++; }
    CHECK(dev.cap_permille == 1000 && steps == 8 && nev == 8 && evs[7].p[2] == GL_TH_CLEAR && !dev.thermal_recovering);
    for (int i = 0; i < 7; i++) CHECK(evs[i].p[2] != GL_TH_CLEAR);
    /* heating up again during recovery ends the recovery and the normal rules apply */
    fresh(); dev.thermal_step_ms = 100; dev.drv.temp.read_temp_x10 = NULL;
    dev.temp_x10 = 560; gl_dev_tick(&dev, 1000);
    dev.temp_x10 = 390; gl_dev_tick(&dev, 1100); gl_dev_tick(&dev, 1200);
    CHECK(dev.thermal_recovering && dev.cap_permille == 300);
    dev.temp_x10 = 460; gl_dev_tick(&dev, 1300);
    CHECK(!dev.thermal_recovering && dev.cap_permille == 200);
    /* an unreadable sensor never triggers a shutdown */
    fresh(); dev.drv.temp.read_temp_x10 = NULL; dev.temp_x10 = GL_TEMP_UNAVAILABLE; nev = 0;
    gl_dev_tick(&dev, 5000);
    CHECK(!dev.thermal_shutdown && dev.panel_on && nev == 0);
}

static void test_imu_rate(void) {
    /* the anchor's 8 ms head-motion budget needs >= 200 Hz: default 400, never below 200, never above 400 */
    uint8_t b[3];
    uint16_t asks[] = {0, 1, 100, 199, 200, 300, 400, 1000}, want[] = {400, 200, 200, 200, 200, 300, 400, 400};
    for (unsigned i = 0; i < sizeof asks / sizeof *asks; i++) {
        fresh(); claim(0);
        b[0] = 1; b[1] = (uint8_t)asks[i]; b[2] = (uint8_t)(asks[i] >> 8);
        CHECK(req(1, GL_MSG_IMU_ENABLE, b, 3) == GL_ST_OK);
        CHECK(resp[1] == (uint8_t)want[i] && resp[2] == (uint8_t)(want[i] >> 8));
        CHECK(dev.imu_rate == want[i]);
    }
    fresh();
    CHECK(dev.imu_rate == 400);
}

int main(void) {
    test_button();
    test_crc_and_cobs();
    test_request_vectors();
    test_corrupt_and_resync();
    test_response_and_event_bytes_match_rust();
    test_calibration();
    test_flash_records();
    test_ownership();
    test_lease();
    test_standalone_mapping();
    test_thermal();
    test_command_errors();
    test_calibration_persistence();
    test_imu_rate();
    test_handover();
    test_thermal_shutdown();
    test_boot();
    test_ring_events();
    printf("%d checks, %d failures\n", checks, failures);
    return failures ? 1 : 0;
}
