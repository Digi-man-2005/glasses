/* Host tests for the ring link (pairing window, bond, notices, feedback), the glasses-button holds,
 * and the ring-status messages against the shared vectors. */
#include <stdio.h>
#include <string.h>
#include "flash_sim.h"
#include "gl_button.h"
#include "gl_dev.h"
#include "gl_ringlink.h"
#include "gl_store.h"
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

int main(void) {
    test_link_manager();
    test_device_persists_the_bond_and_reports();
    test_button_holds_and_feedback();
    test_failed_pairing_feedback_is_distinct();
    test_window_timeout_is_reported_through_tick();
    printf("ring link: %d checks, %d failures\n", checks, failures);
    return failures ? 1 : 0;
}
