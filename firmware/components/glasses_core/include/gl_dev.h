/* Device logic: command handling, host ownership lease, STANDALONE ring/button
 * mapping, thermal policy. Pure and clock-free (callers pass now_ms), so the
 * identical code runs in the host unit tests and on the ESP32-S3. */
#ifndef GL_DEV_H
#define GL_DEV_H
#include "gl_calib.h"
#include "rc_proto.h"
#include "gl_ringlink.h"
#include "gl_hid.h"
#include "gl_drivers.h"
#include "gl_frame.h"

enum { GL_MODE_OFF = 0, GL_MODE_WORK = 1, GL_MODE_GAME = 2 };
enum { GL_VF_AUTO = 0, GL_VF_2D = 1, GL_VF_SBS = 2 };
enum { GL_RING_TAP = 0, GL_RING_DOUBLE = 1, GL_RING_LONG = 2, GL_RING_NEXT = 3, GL_RING_PREV = 4,
       GL_RING_LONG_RELEASE = 5, GL_RING_DOWN = 6, GL_RING_UP = 7, GL_RING_KINDS = 8 };
enum { GL_BTN_PRESS = 0, GL_BTN_RELEASE = 1, GL_BTN_CLICK = 2, GL_BTN_DOUBLE = 3, GL_BTN_LONG = 4 };
enum { GL_ST_OK = 0, GL_ST_UNKNOWN_MSG = 1, GL_ST_BAD_LENGTH = 2, GL_ST_BAD_ARG = 3, GL_ST_UNSUPPORTED = 4, GL_ST_BUSY = 5, GL_ST_HW = 6, GL_ST_THERMAL = 7, GL_ST_FLASH = 8 };
enum { GL_ACT_NONE = 0, GL_ACT_CYCLE_DIMMING, GL_ACT_TOGGLE_VIDEO, GL_ACT_BRIGHTNESS_UP, GL_ACT_BRIGHTNESS_DOWN, GL_ACT_SLEEP_WAKE };
enum { GL_TH_CLEAR = 0, GL_TH_REDUCED = 1, GL_TH_CRITICAL = 2, GL_TH_SHUTDOWN = 3 };
/* Above limit + 10 C the panel powers off; it returns below limit - 5 C, at minimum brightness, then steps back up. */
#define GL_THERMAL_SHUTDOWN_DELTA_X10 100
#define GL_THERMAL_RESUME_DELTA_X10 50

enum {
    GL_MSG_GET_INFO = 1, GL_MSG_PING, GL_MSG_SET_MODE, GL_MSG_SET_BRIGHTNESS, GL_MSG_SET_DIMMING, GL_MSG_SET_PANEL_POWER,
    GL_MSG_SET_VIDEO_FORMAT, GL_MSG_SET_REFRESH_HINT, GL_MSG_SET_EYE_OFFSETS, GL_MSG_GET_CALIBRATION, GL_MSG_IMU_ENABLE,
    GL_MSG_IMU_RECENTRE, GL_MSG_SET_CALIBRATION, GL_MSG_SAVE_CALIBRATION, GL_MSG_HOST_CLAIM,
    GL_MSG_RING_PAIRING, GL_MSG_RING_FORGET, GL_MSG_GET_RING, GL_MSG_SET_RING_MAPPING, GL_MSG_GET_RING_MAPPING,
    GL_MSG_RING_LEARN, GL_MSG_GET_HID_MAP, GL_MSG_CLEAR_HID_MAP,
    GL_EV_BUTTON = 0x0101, GL_EV_THERMAL = 0x0102, GL_EV_FAULT = 0x0103, GL_EV_VIDEO_FORMAT = 0x0104, GL_EV_RING = 0x0105,
    GL_EV_RING_STATUS = 0x0107
};

/* Glasses-button holds (while the button stays down): release after >= 5 s opens the ring pairing window,
 * holding to 10 s forgets the bonded ring. A long press (0.6 s..5 s) acts on RELEASE so a pairing hold never
 * also triggers it. */
#define GL_HOLD_PAIR_MS 5000u
#define GL_HOLD_FORGET_MS 10000u

#define GL_IMU_RATE_MIN 200u     /* the anchor's latency budget depends on this */
#define GL_IMU_RATE_DEFAULT 400u /* BNO086 game rotation vector: up to 400 Hz (confirm at bring-up) */
#define GL_IMU_RATE_MAX 400u

/* STANDALONE must be usable within 3 s of power. ROM + bootloader (before app_main) is estimated at
 * ~0.4 s and must be measured at bring-up; the app-side budget is what is left. */
#define GL_BOOT_BUDGET_MS 3000u
#define GL_BOOT_ROM_ESTIMATE_MS 400u
#define GL_LEASE_MAX_MS 800u /* HOST_CLAIM lease is clamped to this: takeover < 1 s with a 50 ms tick */
#define GL_SETTINGS_COALESCE_MS 2000u
#define GL_SETTINGS_RETRY_MS 10000u

typedef struct gl_dev gl_dev_t;
/* Called for each event the device wants to send to the host. */
typedef void (*gl_emit_fn)(void *ctx, uint16_t msg, const uint8_t *payload, size_t len);

struct gl_dev {
    gl_drivers_t drv;
    gl_emit_fn emit;
    void *emit_ctx;

    char serial[24];
    char panel_type[16];
    uint8_t fw[3], hw_revision, reset_reason;
    uint16_t panel_w, panel_h;
    uint32_t caps;

    uint8_t mode, video_setting, video_detected;
    uint16_t brightness_req, dimming, persisted_dimming, imu_rate;
    bool panel_on, imu_enabled, ring_connected;
    int16_t temp_x10;

    bool host_owned;
    uint16_t lease_ms;
    uint32_t lease_expires; /* valid when host_owned */

    uint8_t mapping[GL_RING_KINDS]; /* GL_ACT_*; flash-backed */
    gl_hid_entry_t hid[GL_HID_MAP_MAX]; /* learned HID usage -> input table (flash-backed) */
    uint8_t hid_n;
    gl_hid_t hid_in;                    /* HID-over-GATT adapter state */
    gl_ringlink_t ring;             /* bonded ring, pairing window, link state */
    uint8_t fb_pattern, fb_step;    /* non-blocking brightness-pulse feedback (STANDALONE, no OSD) */
    uint32_t fb_next;
    bool btn_down, hold_forget_fired, long_pending;
    uint32_t btn_down_at;
    rc_seq_t ring_seq;              /* ring event sequence tracking (drops reconnect replays) */
    bool tap_fired_on_down;         /* the immediate action already ran; swallow the classified press */
    uint32_t tap_fired_at;

    uint16_t cap_permille;
    uint32_t last_thermal_step;
    bool thermal_stepped;
    int16_t thermal_limit_x10, thermal_hysteresis_x10;
    uint32_t thermal_step_ms;
    bool thermal_shutdown, thermal_recovering;

    gl_calib_t ram_calib, flash_calib;
    /* settings are written lazily: GL_SETTINGS_COALESCE_MS after the last change (flash wear) */
    bool settings_dirty, store_fault, fault_reported;
    uint32_t settings_dirty_at, last_now, save_retry_at;
    uint32_t boot_ready_ms; /* app start -> usable, set by gl_dev_start */
    uint32_t start_ms;
    uint32_t rx_bad_frames;
};

/* Bring the glasses to STANDALONE-usable: the remembered dimming and brightness are applied while the
 * panel is still dark, THEN the panel is powered, THEN the video format is set to auto (no flash of
 * full brightness, no waiting for a host). `now_ms` is read again at the end to record boot_ready_ms.
 * Returns the app-side time in ms. BLE/ring reconnect starts afterwards and never blocks this. */
uint32_t gl_dev_start(gl_dev_t *d, uint32_t (*now_ms)(void *), void *now_ctx);
/* Write pending settings now (power-down paths). Returns 0 if nothing pending or saved. */
int gl_dev_flush(gl_dev_t *d);
/* The USB link went away (unplug/suspend): take over now. */
void gl_dev_host_lost(gl_dev_t *d, uint32_t now_ms);
void gl_dev_init(gl_dev_t *d, const gl_drivers_t *drv, gl_emit_fn emit, void *emit_ctx, uint32_t now_ms);
/* Handle one REQUEST. Writes status byte + body into `resp`, sets *resp_len. */
void gl_dev_handle(gl_dev_t *d, uint32_t now_ms, const gl_frame_t *req, uint8_t *resp, size_t *resp_len);
/* Ring or button input. Ownership rule: hosted -> forward, standalone -> act. */
void gl_dev_ring_input(gl_dev_t *d, uint32_t now_ms, uint8_t kind);
/* A ring protocol event (protocol/ring.md) from any adapter. Drops a repeated sequence number, maps
 * the kind to a glasses RING_EVENT kind, and applies the ownership rule (hosted: forward everything;
 * standalone: act on the mapping). Single-press actions bound with nothing on double press or
 * long press run immediately on PRESS_DOWN; every other binding waits for classification. */
void gl_dev_ring_event(gl_dev_t *d, uint32_t now_ms, const rc_event_t *ev);
/* Forget the ring sequence state (new connection): the first event of a new link is always accepted. */
void gl_dev_ring_link_reset(gl_dev_t *d);

/* ---- ring link hooks for the BLE glue (all take the device lock's `now`) ---- */
bool gl_dev_ring_may_bond(gl_dev_t *d, uint32_t now);
void gl_dev_ring_connecting(gl_dev_t *d, uint32_t now);
void gl_dev_ring_connected(gl_dev_t *d, uint32_t now);
void gl_dev_ring_disconnected(gl_dev_t *d, uint32_t now);
bool gl_dev_ring_bonded(gl_dev_t *d, uint32_t now, uint8_t addr_type, const uint8_t addr[6], const char *name);
void gl_dev_ring_pair_failed(gl_dev_t *d, uint32_t now, uint8_t reason);
void gl_dev_ring_incompatible(gl_dev_t *d, uint32_t now);
void gl_dev_ring_battery(gl_dev_t *d, uint8_t percent);
void gl_dev_ring_open_window(gl_dev_t *d, uint32_t now);
void gl_dev_ring_forget(gl_dev_t *d, uint32_t now);
/* The debounced level of the glasses' own button (call every 10 ms with the same level gl_button uses). */
/* ---- HID fallback ---- */
/* An input report from a bonded HID remote (see gl_hid.h for the layouts). */
void gl_dev_hid_report(gl_dev_t *d, uint32_t now, const uint8_t *data, size_t len);
/* Start learn mode for GL_HID_* `target` (-1 cancels). */
void gl_dev_hid_learn(gl_dev_t *d, uint32_t now, int target);
void gl_dev_hid_learned(gl_dev_t *d, uint32_t now, uint16_t usage, uint8_t target); /* called by the adapter */
void gl_dev_hid_learn_failed(gl_dev_t *d, uint32_t now, uint8_t reason);
void gl_dev_hid_clear(gl_dev_t *d);
void gl_dev_button_level(gl_dev_t *d, uint32_t now, bool down);
/* Edit the ring mapping (kind -> GL_ACT_*). Persisted. -1 on a bad kind/action. */
int gl_dev_set_mapping(gl_dev_t *d, uint8_t kind, uint8_t action);
void gl_dev_button_input(gl_dev_t *d, uint32_t now_ms, uint8_t action);
/* Lease expiry and thermal policy. Call every ~100 ms. */
void gl_dev_tick(gl_dev_t *d, uint32_t now_ms);
void gl_dev_video_changed(gl_dev_t *d, uint8_t detected, uint16_t w, uint16_t h, uint16_t hz);
uint16_t gl_dev_applied_brightness(const gl_dev_t *d);
#endif
