# M5 design: STANDALONE console mode, the ring, flash store

Status: **approved and implemented (software part); hardware steps in `docs/bringup.md`.** Deviations from this proposal are listed in the PR description. Everything below is software that can
be built and tested without the ESP32-S3 board; hardware-dependent parts are marked.

Decisions already made (from you): ring is our own design; gesture recognition happens ON the
ring; glasses are the BLE central; custom-GATT adapter is the priority and a BLE HID (HOGP) adapter
with learn mode is the fallback; a `/ring` stand-in firmware (spare ESP32 S3/C3) exposes both; the
gesture and protocol code is portable C so it can move to an nRF52/nRF54 later; default mappings use
press, double press, long press + release, swipe up/down in HOSTED and STANDALONE; the glasses' own
button still covers STANDALONE essentials with no ring.

## 0. Order of work and checkpoints

One branch (`m5`), one draft PR, small commits, push at each checkpoint, one report at the end.

| # | Piece | Tested by |
|---|---|---|
| 1 | Flash A/B store (power-loss safe) replacing the RAM stub | host C tests with a fault-injecting flash simulator |
| 2 | Ownership handover + STANDALONE boot budget | C tests with a fake clock; simulator tests |
| 3 | Ring protocol v1 (`protocol/ring.md`, vectors, Rust types, C codec) + portable gesture recogniser | vectors shared by C and Rust; gesture tests |
| 4 | Glasses BLE central + custom-GATT adapter + HOGP adapter with learn mode + settings service; mapping in flash | C tests (adapters over a fake BLE layer), ESP32-S3 build in CI |
| 5 | `/ring` stand-in firmware (ring GATT + HID consumer control + scripted gestures) | C tests, ESP32-S3 and ESP32-C3 builds in CI |
| 6 | Simulator emits ring events over the new service; host + CLI + docs | Rust integration tests |
| 7 | `docs/bringup.md` | review |

## 1. Flash-backed A/B store (replaces the RAM stub)

**Layer.** A portable `gl_store` over a tiny flash interface:
`read(off,len) / program(off,data) / erase_sector(n)`; sector 4096 B, programming can only clear bits,
erase sets them. On the ESP32-S3 it maps to a dedicated partition `gl_store` (`esp_partition_*`),
not NVS. NVS stays only for BLE bonds (NimBLE's own store).

**Records.** Each record type (calibration, settings, ring/HID mapping) has two sectors A and B.
A record is `magic | version | generation u32 | length | payload | CRC32` (the existing
`GLCL` calibration record is the first user and keeps its format).

**Write.** Pick the sector that does *not* hold the newest valid record, erase it, program the new
record with generation+1, and program the commit marker (the CRC32 word) **last**. A record without
a valid CRC does not exist.
**Read/boot.** Take the valid record with the highest generation; if none, use defaults and say so.

**Why this is power-loss safe.** Whatever instant the power goes, the other sector still holds the
previous complete record. Torn erase or torn program leaves the target invalid, never the old one.

**Wear.** Settings are written 2 s after the last change (coalesced), never on every dimming step.
At 100k erase cycles per sector and two sectors alternating this is not a limit for settings.

**Tests (host, C).** A simulated flash that can stop at *every* byte program and *every* erase
(including erase interrupted half-way leaving random bits, and bit-flips in the last word).
For each cut point, the invariant: after reboot we get either the old or the new record, never a mix,
never a failure to boot; generation only goes forward; two consecutive cuts also hold. Also: both sectors
corrupt -> defaults + fault flag; full-sector wrap; wear counters (erase count per sector stays balanced).

## 2. Ownership handover and STANDALONE boot

Rules (spec §5 stays): HOSTED only with a valid lease; exactly one side acts on any event.

**Handover within 1 s.**
* USB unplug/suspend callback -> STANDALONE immediately (no waiting for the lease).
* Otherwise lease expiry: `HOST_CLAIM` lease is clamped to <= 800 ms and the firmware checks every
  50 ms, so takeover is <= ~850 ms after the host stops talking. (Host keepalive is 100 ms today.)
* On takeover the firmware re-applies STANDALONE state (GAME defaults, remembered dimming, auto video).

**Never double-handled.** A single decision point under the device lock: an event is either
forwarded to the host (HOSTED) or acted on (STANDALONE), decided once. Ring events carry a sequence
number; the firmware drops a repeated sequence (BLE reconnect replays), and the host keeps its
60 ms cross-source dedup. Invariant tested: for every ring event injected at any millisecond
around a lease expiry, `forwarded + acted == 1`.

**STANDALONE boot <= 3 s from power.**
Budget (target, to be confirmed on the board): ROM+bootloader ~0.4 s, app init ~0.3 s, load flash
settings ~0.05 s, **dimming restored before the panel turns on** (no full-brightness flash), panel
+ bridge init ~1.0 s, video auto-detect ~0.5 s, BLE advertising/reconnect starts in the background
(does not block). The portable `gl_boot` runs these as steps against injected driver latencies; the
C test fails if the budget sum or ordering breaks. On the board the firmware logs
`boot_ms` (power-up to "usable") and exposes it in `GET_INFO` debug fields; the bring-up checklist
asks you to send it back. *Not verifiable without hardware:* real panel/bridge init times.

## 3. Ring protocol v1 (`/protocol/ring.md`, versioned)

Everything in one document with test vectors (`protocol/ring_vectors.json`) used by C and Rust.

**Service** (128-bit UUIDs generated for this project, not placeholders; base listed in the doc):

| Characteristic | Props | Content |
|---|---|---|
| Protocol version | read | `major u8, minor u8` (v1.0) |
| Event | notify (encrypted, bonded link only) | 8 bytes: `seq u8, kind u8, ts_ms u32 LE (ring clock, wraps), arg u8` |
| Config | read/write (encrypted) | `double_ms u16, long_ms u16, swipe_min_speed u8, debounce_ms u8, flags u8` persisted on the ring |
| Battery | standard Battery Service (0x180F/0x2A19) | percent |
| Firmware version | standard Device Information (0x180A/0x2A26) | string |

**Event kinds:** 0 press (a completed single press), 1 release (raw edge), 2 double press,
3 long press start, 4 long press release, 5 swipe up, 6 swipe down. `arg` = swipe speed (0-255)
for swipes, else 0. `seq` increments per event so the glasses detect loss and drop replays.

**Raw edges vs gestures.** The ring recognises gestures; it also reports raw press/release edges
(kind 1 is the physical release, and a press-down edge is carried by kind 0 only after the
double-press window, so "press" is a *recognised* single press). *Open point (see §9 Q1):* if you want
a press-down edge for hold-to-talk style use, we add kind 7.

**On the glasses** the ring kinds map to the existing `RING_EVENT` kinds (spec §6): press -> tap,
double press -> double tap, long press start -> long press, swipe up -> swipe next, swipe down -> swipe
prev; long release / raw release are new kinds 5 and 6 (additive; hosts that don't know them ignore
them). Spec §6 gets a minor version bump and `GL_RING_KINDS` grows from 5 to 7; the mapping table in
flash grows with it.

**Bonding.** LE Secure Connections, bonding required, encrypted characteristics. The ring has no
display or keyboard, so pairing is "Just Works" **restricted to a pairing window**: the glasses accept
a new bond only for 60 s after a deliberate action (hold the glasses button 5 s, or a settings write
from the phone). Outside the window only the bonded ring is accepted. That blocks drive-by pairing
without needing a screen. (Trade-off: no man-in-the-middle protection during the window; a passkey
would need a display, which the ring doesn't have.)
**Reconnect.** The glasses store the bonded ring's identity; at power-up they start a directed
connect to it immediately (concurrently with boot, not blocking the 3 s), retry with backoff,
and re-enable notifications. The ring advertises only when not connected.

## 4. Glasses firmware: BLE central and adapters

* NimBLE in **central + peripheral** (ring link + the existing settings service for phones).
* `gl_ring_source` interface (portable) with two adapters:
  1. **Custom GATT** (priority): decodes the Event characteristic, checks `seq`, hands kinds to
     `gl_dev_ring_input`.
  2. **HID over GATT (HOGP)**: subscribes to the HID report characteristics of any bonded
     standard ring/remote, decodes keyboard and consumer-control usages, runs them through a
     configurable **usage -> gesture** table, and feeds the portable `gl_gesture` recogniser (a
     generic HID device only gives edges, so the glasses need to build double/long themselves; this
     is the same code the ring uses).
  * **Learn mode:** the glasses button (or a settings write) selects a gesture to learn, the next
    distinct HID usage pressed is bound to it, stored in flash. A mapping table of 16 usages is stored.
* The glasses' own button keeps working through `gl_gesture` with no ring at all (existing
  `gl_button` becomes a thin wrapper).
* Settings service: mode, dimming, brightness, video format (as today) plus ring status (connected,
  battery), pairing window open/close. Writes still refused while HOSTED.
* Default mappings (flash, editable): press = cycle dimming (0/33/66/100 %); double press = toggle
  2D/SBS; long press = sleep/wake the panel (release ignored by default); swipe up/down = brightness
  +/- 10 %. HOSTED: all forwarded, the host's mapping decides.
* Testable on the host: adapters run over a fake BLE layer (inject GATT notifications / HID reports /
  disconnects). Not testable without hardware: real radio, real pairing, real HOGP rings, NimBLE
  central behaviour in the field (CI only proves it compiles for ESP32-S3).

## 5. `/ring` firmware v0 (stand-in ring)

* ESP-IDF project for a spare ESP32-S3 or ESP32-C3 (selected by target). NimBLE peripheral exposing
  **both** our ring service **and** a standard HID consumer-control profile (play/pause, next,
  previous, volume), so it also works as a media remote on a Mac or phone.
* Button -> `gl_gesture` -> ring events (same portable code as the glasses). Test mode (hold at boot,
  or a UART/characteristic command) emits scripted gesture sequences for automated tests.
* Portable core in `common/ring_core/` (gesture recogniser, event/config codec); consumed by the
  glasses firmware, the ring firmware and the host test build, so it can move to an nRF52/nRF54
  with only a BLE shim to rewrite.
* Low-power behaviour (sleep, connection intervals) is designed for later chips and is **not**
  tuned on this stand-in.

## 6. Simulator, host, CLI

* Simulator models the ring service: emits the new events, `seq`, reconnect replays and loss; new
  debug messages for raw gesture sequences; the model's mapping/handover logic follows the C core
  (shared vectors keep them aligned).
* Host: ring kinds 5/6 appear in `RING_EVENT`; mapping config accepts them; `glassesctl ring` shows
  link status/battery.
* Tests: handover under 1 s with real timing in the simulator; no double handling across the lease
  boundary; reconnect; replay dropped.

## 7. Bring-up (`docs/bringup.md`)

Flashing the ESP32-S3 (ESP-IDF 5.3.2, exact commands), wiring the BNO086 and the button, all pins in
one header `firmware/main/board_config.h`, first-boot checks (serial log, `boot_ms`, USB enumeration,
IMU rate, button, flash store round-trip with power cuts), what to send back. BNO086 wiring
proposal: **SPI** (SCK, MOSI, MISO, CS, INT, RST; PS0/PS1 straps for SPI), because it handles a
400 Hz game-rotation-vector with a hardware interrupt more comfortably than I2C. BNO086 is
specified up to 400 Hz for this report; the bring-up measures the real rate.

## 8. Dependencies

* Ceva **SH-2** reference library (Apache-2.0, a handful of C files) for the BNO086 driver: **needs
  your approval** (heavy-ish, vendored). Without it I would only write the driver interface and a
  fake for tests. Until you say yes, the real IMU driver is *not* started.
* Nothing else new: NimBLE and ESP-IDF are already in the build.

## 9. Questions for you

1. Raw press-down edge: the ring emits "press" only after the double-press window (about 300 ms
   late). Do you want an additional immediate press-down event (kind 7) for hold-style use? Default
   if you don't answer: no.
2. Pairing: "Just Works inside a 60 s window opened by a deliberate action" is my proposal. OK?
3. Approve the SH-2 library dependency for the BNO086 driver?
4. `common/ring_core/` as the shared portable code location: OK?
5. BNO086 over SPI (not I2C): OK?
6. CI: build the ring firmware for both ESP32-S3 and ESP32-C3 in CI (adds a few minutes)?

## 10. What "done" means for the software part

All logic above tested on the host and in the simulator; ESP32-S3 (glasses) and ring builds pass in
CI; `docs/bringup.md` written. Then I stop and report. Real pairing with your ring and the PS5 test
come after the board arrives.
