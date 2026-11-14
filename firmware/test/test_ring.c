/* Host tests for the ring link (pairing window, bond, notices, feedback), the glasses-button holds,
 * and the ring-status messages against the shared vectors. */
#include <stdio.h>
#include <string.h>
#include "flash_sim.h"
#include "gl_button.h"
#include "gl_dev.h"
#include "gl_ringlink.h"
#include "gl_store.h"
#include "rc_app.h"
#include "vectors_gen.h"

static int checks, failures;
#define CHECK(c) do { checks++; if (!(c)) { failures++; printf("FAIL %s:%d: %s\n", __FILE__, __LINE__, #c); } } while (0)

/* ---- recording drivers ---- */
static gl_dev_t dev;
static int nev; static uint16_t evmsg[16]; static uint8_t evp[16][40]; static size_t evn[16];
static void emit(void *c, uint16_t msg, const uint8_t *p, size_t n) { (void)c; if (nev < 16) { evmsg[nev] = msg; evn[nev] = n; memcpy(evp[nev], p, n > 40 ? 40 : n); nev++; } }
static uint16_t bri_log[64]; static int nbri;
static int rec_bri(void *c, uint16_t v) { (void)c; if (nbri < 64) bri_log[nbri++] = v; return 0; }

static fsim_t f; static gl_flashstore_t fs; static gl_flash_t fl;
static void boot(uint32_t now) {
    gl_drivers_t d; gl_stub_drivers(&d);
    fsim_power_on(&f);
    fl = fsim_ops(&f); gl_flashstore_init(&fs, &fl); gl_store_bind(&d.store, &fs);
    d.panel.set_brightness = rec_bri;
    nev = 0; nbri = 0;
    gl_dev_init(&dev, &d, emit, NULL, now);
}
static void fresh_flash(void) { fsim_init(&f, 5); }

static uint8_t resp[GL_MAX_PAYLOAD + 2]; static size_t rlen;
static uint8_t req(uint32_t now, uint16_t msg, const uint8_t *p, size_t n) { gl_frame_t fr = {GL_KIND_REQUEST, msg, 1, (uint16_t)n, p}; gl_dev_handle(&dev, now, &fr, resp, &rlen); return resp[0]; }
static uint8_t req8(uint32_t now, uint16_t msg, uint8_t v) { return req(now, msg, &v, 1); }
static int wire_of(uint8_t kind, uint16_t msg, const uint8_t *p, size_t n, uint8_t *w) { return gl_frame_encode(kind, msg, 1, p, n, w, GL_MAX_WIRE); }
static int same(const uint8_t *a, size_t an, const uint8_t *b, size_t bn) { return an == bn && memcmp(a, b, an) == 0; }

static const uint8_t ADDR[6] = {0xC0, 0xDE, 0x00, 0x11, 0x22, 0x33};

static void test_link_manager(void) {
    gl_ringlink_t l; gl_ringlink_init(&l);
    gl_ringstatus_t s, n; char txt[64];
    gl_ringlink_status(&l, 0, &s);
    CHECK(s.state == GL_RS_NONE && s.battery == 255 && s.name[0] == 0);
    /* nobody may bond while the window is closed; the attempt is reported */
    CHECK(!gl_ringlink_may_bond(&l, 0));
    CHECK(!gl_ringlink_bonded(&l, 10, 0, ADDR, "Ring-7"));
    CHECK(gl_ringlink_take_notice(&l, &n) && n.state == GL_RS_PAIR_FAILED && n.reason == GL_RR_WINDOW_CLOSED && !l.bond.present);
    CHECK(strcmp(gl_ringlink_text(&n, txt, sizeof txt), "Ring pairing failed: pairing window is closed") == 0);
    /* open the window: 60 s, counting down */
    gl_ringlink_open_window(&l, 1000);
    gl_ringlink_status(&l, 1000, &s);
    CHECK(s.state == GL_RS_PAIRING_OPEN && s.window_s == 60);
    gl_ringlink_status(&l, 31000, &s);
    CHECK(s.window_s == 30);
    CHECK(gl_ringlink_may_bond(&l, 60999) && !gl_ringlink_may_bond(&l, 61000));
    /* bonding inside the window works once and closes it */
    CHECK(gl_ringlink_bonded(&l, 5000, 1, ADDR, "Ring-7"));
    CHECK(l.bond.present && l.bond_dirty && l.connected && !l.window_open && strcmp(l.bond.name, "Ring-7") == 0 && l.bond.addr_type == 1 && memcmp(l.bond.addr, ADDR, 6) == 0);
    CHECK(gl_ringlink_take_notice(&l, &n) && n.state == GL_RS_PAIRED);
    CHECK(strcmp(gl_ringlink_text(&n, txt, sizeof txt), "Ring paired: Ring-7") == 0);
    gl_ringlink_status(&l, 5000, &s);
    CHECK(s.state == GL_RS_CONNECTED);
    gl_ringlink_battery(&l, 87); gl_ringlink_status(&l, 5000, &s); CHECK(s.battery == 87);
    gl_ringlink_battery(&l, 200); gl_ringlink_status(&l, 5000, &s); CHECK(s.battery == 255);
    /* a second attempt (window closed again) cannot replace the bond */
    CHECK(!gl_ringlink_bonded(&l, 6000, 1, (const uint8_t[]){1, 2, 3, 4, 5, 6}, "Intruder") && strcmp(l.bond.name, "Ring-7") == 0);
    gl_ringlink_take_notice(&l, &n);
    /* link states */
    gl_ringlink_disconnected(&l);
    gl_ringlink_status(&l, 7000, &s); CHECK(s.state == GL_RS_SEARCHING && s.battery == 255);
    gl_ringlink_connecting(&l); gl_ringlink_status(&l, 7000, &s); CHECK(s.state == GL_RS_CONNECTING);
    gl_ringlink_connected(&l); gl_ringlink_status(&l, 7000, &s); CHECK(s.state == GL_RS_CONNECTED);
    /* window timeout without a ring: reported */
    gl_ringlink_open_window(&l, 10000);
    gl_ringlink_tick(&l, 69999); CHECK(!gl_ringlink_take_notice(&l, &n) && l.window_open);
    gl_ringlink_tick(&l, 70000);
    CHECK(gl_ringlink_take_notice(&l, &n) && n.state == GL_RS_PAIR_FAILED && n.reason == GL_RR_TIMEOUT && !l.window_open);
    /* incompatible version */
    gl_ringlink_incompatible(&l); CHECK(gl_ringlink_take_notice(&l, &n) && n.state == GL_RS_INCOMPATIBLE);
    /* forget: bond gone, glue told to delete the keys, notice names the ring */
    gl_ringlink_forget(&l, 80000);
    CHECK(!l.bond.present && l.forget_pending && l.bond_dirty && !l.connected);
    CHECK(gl_ringlink_take_notice(&l, &n) && n.state == GL_RS_FORGOTTEN && strcmp(n.name, "Ring-7") == 0);
    gl_ringlink_forget_done(&l); CHECK(!l.forget_pending);
    gl_ringlink_status(&l, 80000, &s); CHECK(s.state == GL_RS_NONE);
    /* an explicit close ends the window quietly */
    gl_ringlink_open_window(&l, 1); gl_ringlink_close_window(&l); CHECK(!gl_ringlink_may_bond(&l, 2));
    /* very long names are cut, not overflowed */
    gl_ringlink_open_window(&l, 100);
    CHECK(gl_ringlink_bonded(&l, 200, 0, ADDR, "A-very-long-ring-name-that-does-not-fit") && strlen(l.bond.name) == GL_RING_NAME_MAX);
}

static void test_device_persists_the_bond_and_reports(void) {
    fresh_flash(); boot(0);
    CHECK(!dev.ring.bond.present);
    /* pairing needs a window; the result becomes a RING_STATUS event with the shared bytes */
    CHECK(!gl_dev_ring_bonded(&dev, 100, 1, ADDR, "Ring-7") && nev == 1 && evmsg[0] == GL_EV_RING_STATUS && evp[0][0] == GL_RS_PAIR_FAILED && evp[0][2] == GL_RR_WINDOW_CLOSED);
    nev = 0;
    CHECK(req8(200, GL_MSG_RING_PAIRING, 1) == GL_ST_OK && dev.ring.window_open);
    CHECK(nev == 1 && evp[0][0] == GL_RS_PAIRING_OPEN && evp[0][3] == 60);
    nev = 0;
    gl_dev_ring_battery(&dev, 64);
    CHECK(gl_dev_ring_bonded(&dev, 3000, 1, ADDR, "Ring-7"));
    uint8_t w[GL_MAX_WIRE];
    CHECK(nev == 1);
    int wn = wire_of(GL_KIND_EVENT, evmsg[0], evp[0], evn[0], w);
    CHECK(same(w, (size_t)wn, evt_frames[3].data, evt_frames[3].len)); /* ring_status_paired */
    CHECK(dev.ring_connected);
    /* GET_RING bytes match the Rust vector (connected, 87 %, "Ring-7") */
    gl_dev_ring_battery(&dev, 87);
    req(3100, GL_MSG_GET_RING, NULL, 0);
    wn = wire_of(GL_KIND_RESPONSE, GL_MSG_GET_RING, resp, rlen, w);
    CHECK(same(w, (size_t)wn, resp_frames[3].data, resp_frames[3].len));
    /* the bond survives a power cycle once flushed; the ring is searched for, not "connected" */
    CHECK(gl_dev_flush(&dev) == 0);
    boot(10000);
    CHECK(dev.ring.bond.present && strcmp(dev.ring.bond.name, "Ring-7") == 0 && memcmp(dev.ring.bond.addr, ADDR, 6) == 0 && dev.ring.bond.addr_type == 1);
    gl_ringstatus_t s; gl_ringlink_status(&dev.ring, 10000, &s);
    CHECK(s.state == GL_RS_SEARCHING && !dev.ring_connected);
    /* forget through the request: persists too */
    CHECK(req(11000, GL_MSG_RING_FORGET, NULL, 0) == GL_ST_OK && !dev.ring.bond.present && dev.ring.forget_pending);
    CHECK(gl_dev_flush(&dev) == 0);
    boot(20000);
    CHECK(!dev.ring.bond.present);
    /* request errors */
    CHECK(req8(0, GL_MSG_RING_PAIRING, 2) == GL_ST_BAD_ARG);
    CHECK(req(0, GL_MSG_RING_FORGET, (const uint8_t[]){1}, 1) == GL_ST_BAD_LENGTH);
    CHECK(req(0, GL_MSG_GET_RING, (const uint8_t[]){1}, 1) == GL_ST_BAD_LENGTH);
    /* mapping through the requests */
    CHECK(req(0, GL_MSG_SET_RING_MAPPING, (const uint8_t[]){GL_RING_UP, GL_ACT_SLEEP_WAKE}, 2) == GL_ST_OK && dev.mapping[GL_RING_UP] == GL_ACT_SLEEP_WAKE);
    CHECK(req(0, GL_MSG_SET_RING_MAPPING, (const uint8_t[]){9, 1}, 2) == GL_ST_BAD_ARG && req(0, GL_MSG_SET_RING_MAPPING, (const uint8_t[]){0, 77}, 2) == GL_ST_BAD_ARG);
    req(0, GL_MSG_GET_RING_MAPPING, NULL, 0);
    wn = wire_of(GL_KIND_RESPONSE, GL_MSG_GET_RING_MAPPING, resp, rlen, w);
    (void)wn;
    CHECK(rlen == 1 + 1 + GL_RING_KINDS && resp[1] == GL_RING_KINDS && resp[2 + GL_RING_UP] == GL_ACT_SLEEP_WAKE);
    /* a failed pairing event matches the shared bytes (auth failure, no name, unknown battery) */
    boot(30000); nev = 0;
    gl_dev_ring_pair_failed(&dev, 31000, GL_RR_AUTH_FAILED);
    wn = wire_of(GL_KIND_EVENT, evmsg[0], evp[0], evn[0], w);
    CHECK(nev == 1 && same(w, (size_t)wn, evt_frames[4].data, evt_frames[4].len));
}

static uint16_t last_bri(void) { return nbri ? bri_log[nbri - 1] : 0xFFFF; }

static void run_ticks(uint32_t from, uint32_t to) { for (uint32_t t = from; t <= to; t += 50) gl_dev_tick(&dev, t); }

static void test_button_holds_and_feedback(void) {
    fresh_flash(); boot(0);
    /* a 0.8 s long press acts on RELEASE (sleep/wake), not while held */
    gl_dev_button_input(&dev, 800, GL_BTN_LONG);
    gl_dev_button_level(&dev, 0, true);
    gl_dev_button_level(&dev, 800, true);
    CHECK(dev.panel_on && dev.long_pending);
    gl_dev_button_level(&dev, 1500, false);
    CHECK(!dev.panel_on && !dev.long_pending);
    gl_dev_ring_input(&dev, 1600, GL_RING_LONG); /* wake again */
    CHECK(dev.panel_on);

    /* a 5.2 s hold opens the pairing window on release and does NOT run the long-press action */
    nev = 0; nbri = 0;
    uint32_t t0 = 10000;
    gl_dev_button_level(&dev, t0, true);
    gl_dev_button_input(&dev, t0 + 600, GL_BTN_LONG);
    gl_dev_button_level(&dev, t0 + 5000, true);
    CHECK(!dev.ring.window_open && dev.panel_on);
    gl_dev_button_level(&dev, t0 + 5200, false);
    CHECK(dev.ring.window_open && dev.panel_on && !dev.long_pending);
    CHECK(nev == 1 && evmsg[0] == GL_EV_RING_STATUS && evp[0][0] == GL_RS_PAIRING_OPEN);
    /* feedback: the picture dips and then returns to the normal brightness (non-blocking, driven by tick) */
    CHECK(nbri >= 1 && bri_log[0] == 40);
    run_ticks(t0 + 5250, t0 + 5700);
    CHECK(last_bri() == 800 && dev.fb_pattern == 0);

    /* 10 s hold: forget fires once WHILE held, and the release afterwards does nothing more */
    fresh_flash(); boot(0);
    gl_dev_ring_open_window(&dev, 100);
    gl_dev_ring_bonded(&dev, 200, 0, ADDR, "Ring-7");
    nev = 0;
    gl_dev_button_level(&dev, 20000, true);
    gl_dev_button_level(&dev, 29999, true);
    CHECK(dev.ring.bond.present);
    gl_dev_button_level(&dev, 30000, true);
    CHECK(!dev.ring.bond.present && dev.ring.forget_pending && nev == 1 && evp[0][0] == GL_RS_FORGOTTEN);
    gl_dev_button_level(&dev, 30500, true);
    gl_dev_button_level(&dev, 31000, false);
    CHECK(nev == 1 && !dev.ring.window_open); /* no pairing window opened by the release */

    /* a short hold (3 s, no long press pending in hosted) opens nothing */
    fresh_flash(); boot(0); nev = 0;
    gl_dev_button_level(&dev, 100, true);
    gl_dev_button_level(&dev, 3100, false);
    CHECK(nev == 0 && !dev.ring.window_open);

    /* HOSTED: the button is forwarded, a long press does not act locally, feedback does not touch the picture; holds still work */
    fresh_flash(); boot(0);
    req(0, GL_MSG_HOST_CLAIM, (const uint8_t[]){0x20, 0x03}, 2); nev = 0; nbri = 0;
    gl_dev_button_level(&dev, 100, true);
    gl_dev_button_input(&dev, 700, GL_BTN_LONG);
    CHECK(nev == 1 && evmsg[0] == GL_EV_BUTTON && !dev.long_pending);
    gl_dev_button_level(&dev, 300, false);
    CHECK(dev.panel_on);
    nev = 0; nbri = 0;
    gl_dev_ring_open_window(&dev, 400);
    CHECK(nev == 1 && evp[0][0] == GL_RS_PAIRING_OPEN && nbri == 0 && dev.fb_pattern == 0);
}

static void test_failed_pairing_feedback_is_distinct(void) {
    fresh_flash(); boot(0);
    nbri = 0;
    gl_dev_ring_open_window(&dev, 0);
    run_ticks(50, 400);
    int open_dips = 0; for (int i = 0; i < nbri; i++) open_dips += bri_log[i] == 40;
    nbri = 0;
    gl_dev_ring_pair_failed(&dev, 1000, GL_RR_AUTH_FAILED);
    run_ticks(1050, 1800);
    int fail_dips = 0; for (int i = 0; i < nbri; i++) fail_dips += bri_log[i] == 40;
    nbri = 0;
    gl_dev_ring_open_window(&dev, 2000);
    gl_dev_ring_bonded(&dev, 2100, 0, ADDR, "Ring-7");
    run_ticks(2150, 2900);
    int ok_dips = 0; for (int i = 0; i < nbri; i++) ok_dips += bri_log[i] == 40;
    CHECK(open_dips == 1 && fail_dips == 3 && ok_dips >= 2);
    CHECK(last_bri() == 800);
}

static void test_window_timeout_is_reported_through_tick(void) {
    fresh_flash(); boot(0);
    gl_dev_ring_open_window(&dev, 1000);
    nev = 0;
    run_ticks(1050, 61000);
    CHECK(nev == 1 && evp[0][0] == GL_RS_PAIR_FAILED && evp[0][2] == GL_RR_TIMEOUT);
    CHECK(!dev.ring.window_open);
}

/* ---- HID-over-GATT fallback ---- */
static const uint8_t CONSUMER_PLAY[2] = {0xCD, 0x00}, CONSUMER_NONE[2] = {0, 0};
static const uint8_t CONSUMER_VOLUP[2] = {0xE9, 0x00};

static void hid_ticks(uint32_t from, uint32_t to) { for (uint32_t t = from; t <= to; t += 10) gl_dev_tick(&dev, t); }
/* press at t, hold (ticking, as the real control task does), release at t + hold */
static void hid_press_release(uint32_t t, const uint8_t *key, uint32_t hold_ms) {
    gl_dev_hid_report(&dev, t, key, 2);
    hid_ticks(t + 10, t + hold_ms - 10);
    gl_dev_hid_report(&dev, t + hold_ms, CONSUMER_NONE, 2);
}

static void test_hid_parsing(void) {
    uint16_t u[GL_HID_MAX_DOWN];
    uint8_t kb[8] = {0x02, 0, 0x4F, 0x50, 0, 0, 0, 0}; /* shift + right/left arrow */
    CHECK(gl_hid_usages(kb, 8, u) == 2 && u[0] == 0x074F && u[1] == 0x0750);
    uint8_t roll[8] = {0, 0, 1, 0, 0, 0, 0, 0}; /* rollover error code: not a key */
    CHECK(gl_hid_usages(roll, 8, u) == 0);
    CHECK(gl_hid_usages(CONSUMER_PLAY, 2, u) == 1 && u[0] == 0x0CCD);
    CHECK(gl_hid_usages(CONSUMER_NONE, 2, u) == 0);
    uint8_t big[2] = {0x00, 0x05}; /* 0x0500 is not a consumer usage we map */
    CHECK(gl_hid_usages(big, 2, u) == 0);
    uint8_t odd[5] = {1, 2, 3, 4, 5};
    fresh_flash(); boot(0);
    gl_dev_hid_report(&dev, 10, odd, 5);
    CHECK(dev.hid_in.unsupported == 1);
}

static void test_hid_learn_and_use(void) {
    fresh_flash(); boot(0);
    nev = 0;
    /* an unlearned key does nothing */
    hid_press_release(100, CONSUMER_PLAY, 50);
    hid_ticks(200, 900);
    CHECK(dev.dimming == 0 && nev == 0);
    /* learn the play/pause key as THE BUTTON: the learning press itself does nothing */
    gl_dev_hid_learn(&dev, 1000, GL_HID_BUTTON);
    gl_dev_hid_report(&dev, 1100, CONSUMER_PLAY, 2);
    gl_dev_hid_report(&dev, 1150, CONSUMER_NONE, 2);
    hid_ticks(1200, 1900);
    CHECK(dev.hid_n == 1 && dev.hid[0].usage == 0x0CCD && dev.hid[0].target == GL_HID_BUTTON);
    CHECK(nev == 1 && evmsg[0] == GL_EV_RING_STATUS && evp[0][0] == GL_RS_HID_LEARNED && dev.dimming == 0);
    CHECK(memcmp(&evp[0][5], "0CCD>button", 11) == 0);
    gl_ringstatus_t s; memcpy(s.name, &evp[0][5], 11); s.name[11] = 0; s.state = GL_RS_HID_LEARNED;
    char txt[64]; CHECK(strcmp(gl_ringlink_text(&s, txt, sizeof txt), "Remote learned: 0CCD>button") == 0);
    /* a short press -> single press after the double window -> cycle dimming (the default mapping) */
    nev = 0;
    hid_press_release(3000, CONSUMER_PLAY, 80);
    hid_ticks(3090, 3300);
    CHECK(dev.dimming == 0); /* not yet: waiting for a possible double press */
    hid_ticks(3310, 3700);
    CHECK(dev.dimming == 333);
    /* a double press -> toggle video, not dimming */
    uint8_t before = dev.video_setting;
    hid_press_release(5000, CONSUMER_PLAY, 60);
    hid_ticks(5070, 5090);
    hid_press_release(5100, CONSUMER_PLAY, 60);
    hid_ticks(5170, 5700);
    CHECK(dev.dimming == 333 && dev.video_setting != before);
    /* held past the long-press time -> sleep/wake (panel off), once */
    hid_press_release(8000, CONSUMER_PLAY, 800);
    hid_ticks(8810, 9300);
    CHECK(!dev.panel_on);
    /* the table survives a power cycle */
    CHECK(gl_dev_flush(&dev) == 0);
    boot(20000);
    CHECK(dev.hid_n == 1 && dev.hid[0].usage == 0x0CCD);
    /* swipe targets act immediately, every press, with their own sequence numbers (no replay-drop) */
    gl_dev_hid_learn(&dev, 21000, GL_HID_SWIPE_UP);
    gl_dev_hid_report(&dev, 21100, CONSUMER_VOLUP, 2);
    gl_dev_hid_report(&dev, 21150, CONSUMER_NONE, 2);
    CHECK(dev.hid_n == 2);
    dev.brightness_req = 300; /* headroom below the 1000 clamp */
    uint16_t b0 = dev.brightness_req;
    hid_press_release(22000, CONSUMER_VOLUP, 40);
    hid_press_release(22200, CONSUMER_VOLUP, 40);
    CHECK(dev.brightness_req == b0 + 200);
    /* holding the key does not repeat */
    gl_dev_hid_report(&dev, 23000, CONSUMER_VOLUP, 2);
    gl_dev_hid_report(&dev, 23100, CONSUMER_VOLUP, 2);
    gl_dev_hid_report(&dev, 23200, CONSUMER_NONE, 2);
    CHECK(dev.brightness_req == b0 + 300); /* one press of a held key = one step */
    /* rebinding the same usage replaces its entry */
    gl_dev_hid_learn(&dev, 24000, GL_HID_SWIPE_DOWN);
    gl_dev_hid_report(&dev, 24100, CONSUMER_VOLUP, 2);
    gl_dev_hid_report(&dev, 24150, CONSUMER_NONE, 2);
    CHECK(dev.hid_n == 2 && dev.hid[1].usage == 0x0CE9 && dev.hid[1].target == GL_HID_SWIPE_DOWN);
}

static void test_hid_learn_failures_and_requests(void) {
    fresh_flash(); boot(0);
    /* timeout */
    gl_dev_hid_learn(&dev, 1000, GL_HID_BUTTON);
    nev = 0;
    hid_ticks(1010, 1000 + GL_HID_LEARN_MS - 10);
    CHECK(nev == 0);
    hid_ticks(1000 + GL_HID_LEARN_MS, 1000 + GL_HID_LEARN_MS + 20);
    CHECK(nev == 1 && evp[0][0] == GL_RS_HID_LEARN_FAILED && evp[0][2] == GL_RR_TIMEOUT);
    /* a key pressed after the timeout is not learned */
    gl_dev_hid_report(&dev, 20000, CONSUMER_PLAY, 2);
    CHECK(dev.hid_n == 0);
    gl_dev_hid_report(&dev, 20010, CONSUMER_NONE, 2);
    /* cancel */
    gl_dev_hid_learn(&dev, 30000, GL_HID_BUTTON);
    gl_dev_hid_learn(&dev, 30100, -1);
    gl_dev_hid_report(&dev, 30200, CONSUMER_PLAY, 2);
    CHECK(dev.hid_n == 0);
    gl_dev_hid_report(&dev, 30210, CONSUMER_NONE, 2);
    /* table full */
    for (uint16_t i = 0; i < GL_HID_MAP_MAX; i++) {
        uint8_t key[2] = {(uint8_t)(0x10 + i), 0};
        gl_dev_hid_learn(&dev, 40000 + i * 100u, GL_HID_BUTTON);
        gl_dev_hid_report(&dev, 40010 + i * 100u, key, 2);
        gl_dev_hid_report(&dev, 40020 + i * 100u, CONSUMER_NONE, 2);
    }
    CHECK(dev.hid_n == GL_HID_MAP_MAX);
    nev = 0;
    gl_dev_hid_learn(&dev, 50000, GL_HID_BUTTON);
    uint8_t extra[2] = {0xF0, 0x01};
    gl_dev_hid_report(&dev, 50010, extra, 2);
    CHECK(nev == 1 && evp[0][0] == GL_RS_HID_LEARN_FAILED && evp[0][2] == GL_RR_TABLE_FULL && dev.hid_n == GL_HID_MAP_MAX);
    /* requests: learn (bad arg, cancel), read the table, clear it */
    CHECK(req8(0, GL_MSG_RING_LEARN, 9) == GL_ST_BAD_ARG && req8(0, GL_MSG_RING_LEARN, 255) == GL_ST_OK && req8(0, GL_MSG_RING_LEARN, 1) == GL_ST_OK && dev.hid_in.learn_target == GL_HID_SWIPE_UP);
    req(0, GL_MSG_GET_HID_MAP, NULL, 0);
    CHECK(rlen == 1 + 1 + (size_t)GL_HID_MAP_MAX * 3 && resp[1] == GL_HID_MAP_MAX && resp[2] == 0x10 && resp[3] == 0x0C && resp[4] == GL_HID_BUTTON);
    CHECK(req(0, GL_MSG_CLEAR_HID_MAP, NULL, 0) == GL_ST_OK && dev.hid_n == 0);
    /* hosted: HID input is forwarded like any ring input, nothing acted on locally */
    fresh_flash(); boot(0);
    gl_dev_hid_learn(&dev, 100, GL_HID_SWIPE_UP);
    gl_dev_hid_report(&dev, 110, CONSUMER_VOLUP, 2);
    gl_dev_hid_report(&dev, 120, CONSUMER_NONE, 2);
    req(0, GL_MSG_HOST_CLAIM, (const uint8_t[]){0x20, 0x03}, 2);
    nev = 0;
    uint16_t b = dev.brightness_req;
    gl_dev_hid_report(&dev, 200, CONSUMER_VOLUP, 2);
    CHECK(nev == 1 && evmsg[0] == GL_EV_RING && evp[0][0] == 3 && dev.brightness_req == b); /* kind 3 = swipe next */
}

/* ---- the ring firmware's logic and the glasses firmware's logic, wired together in-process ---- */
static void ring_run(rc_app_t *a, uint32_t t0, uint32_t until, int drop_nth) {
    int count = 0;
    for (uint32_t t = 0; t <= until; t++) {
        rc_event_t ev[RC_APP_MAX_OUT];
        int n = rc_app_update(a, t, false, ev);
        for (int i = 0; i < n; i++) {
            uint8_t wire[RC_EVENT_LEN], back[RC_EVENT_LEN];
            rc_event_encode(&ev[i], wire);          /* what goes over the air ... */
            rc_event_t rx;
            CHECK(rc_event_decode(wire, RC_EVENT_LEN, &rx));  /* ... and what the glasses decode */
            rc_event_encode(&rx, back);
            CHECK(memcmp(wire, back, RC_EVENT_LEN) == 0);
            if (drop_nth && ++count % drop_nth == 0) continue; /* radio loss */
            gl_dev_ring_event(&dev, t0 + t, &rx);
        }
        gl_dev_tick(&dev, t0 + t);
    }
}

static void test_ring_firmware_loopback(void) {
    rc_config_t cfg; rc_config_defaults(&cfg);
    /* press: one dimming step, after classification (double press is bound by default) */
    fresh_flash(); boot(0);
    rc_app_t a; rc_app_init(&a, &cfg);
    rc_app_script_start(&a, RC_SCRIPT_PRESS, 0);
    ring_run(&a, 0, 1000, 0);
    CHECK(dev.dimming == 333);
    /* double press: video toggled, dimming untouched */
    fresh_flash(); boot(0); rc_app_init(&a, &cfg);
    uint8_t v0 = dev.video_setting;
    rc_app_script_start(&a, RC_SCRIPT_DOUBLE, 0);
    ring_run(&a, 0, 1000, 0);
    CHECK(dev.dimming == 0 && dev.video_setting != v0);
    /* long press: panel sleeps on the long-press start; the release does nothing more */
    fresh_flash(); boot(0); rc_app_init(&a, &cfg);
    rc_app_script_start(&a, RC_SCRIPT_LONG, 0);
    ring_run(&a, 0, 1500, 0);
    CHECK(!dev.panel_on);
    /* swipes: brightness up and down */
    fresh_flash(); boot(0); rc_app_init(&a, &cfg);
    dev.brightness_req = 500;
    rc_app_script_start(&a, RC_SCRIPT_SWIPE_UP, 0); ring_run(&a, 0, 50, 0);
    CHECK(dev.brightness_req == 600);
    rc_app_script_start(&a, RC_SCRIPT_SWIPE_DOWN, 100); ring_run(&a, 100, 50, 0);
    CHECK(dev.brightness_req == 500);
    /* the whole script, hosted: every event (14) is forwarded with the right kind, nothing is acted on */
    fresh_flash(); boot(0); rc_app_init(&a, &cfg);
    req(0, GL_MSG_HOST_CLAIM, (const uint8_t[]){0x20, 0x03}, 2);
    nev = 0; int ev_before = 0; (void)ev_before;
    rc_app_script_start(&a, RC_SCRIPT_ALL, 0);
    /* keep the lease alive while the script runs (the host would be pinging) */
    for (uint32_t t = 0; t <= 8000; t++) {
        rc_event_t ev[RC_APP_MAX_OUT];
        int n = rc_app_update(&a, t, false, ev);
        for (int i = 0; i < n; i++) gl_dev_ring_event(&dev, t, &ev[i]);
        if (t % 200 == 0) req(t, GL_MSG_PING, (const uint8_t[]){1, 0, 0, 0}, 4);
    }
    int rings = 0; for (int i = 0; i < nev; i++) rings += evmsg[i] == GL_EV_RING;
    CHECK(rings == 14 && nev == 14); /* every ring event of the script was forwarded, nothing else */
    CHECK(dev.dimming == 0 && dev.panel_on);
    /* lost packets: the glasses count them and keep working */
    fresh_flash(); boot(0); rc_app_init(&a, &cfg);
    dev.brightness_req = 300;
    for (int k = 0; k < 5; k++) { rc_app_script_start(&a, RC_SCRIPT_SWIPE_UP, k * 100u); ring_run(&a, k * 100u, 50, k == 2 ? 1 : 0); }
    CHECK(dev.ring_seq.lost == 1 && dev.brightness_req == 700); /* four of five swipes arrived, the gap was counted */
}

int main(void) {
    test_ring_firmware_loopback();
    test_hid_parsing();
    test_hid_learn_and_use();
    test_hid_learn_failures_and_requests();
    test_link_manager();
    test_device_persists_the_bond_and_reports();
    test_button_holds_and_feedback();
    test_failed_pairing_feedback_is_distinct();
    test_window_timeout_is_reported_through_tick();
    printf("ring link: %d checks, %d failures\n", checks, failures);
    return failures ? 1 : 0;
}
