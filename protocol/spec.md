# Glasses Control Protocol — Specification (v1)

Normative for firmware (`/firmware`), host (`/protocol` Rust crate used by `/host/*`
and `/sim`), and the SDKs. Nothing here encodes panel/bridge/dimmer register
values; those live behind firmware driver interfaces (`TODO(datasheet)`).

Two interfaces:

1. **Device protocol** — host ⇄ ESP32-S3 over USB CDC (TCP in the simulator).
2. **Orientation HID report** — ESP32-S3 → host, 400 Hz by default (never below 200 Hz), only while enabled.

The host JSON-RPC API is in `/protocol/api.md`. The ring BLE GATT service is in §9.

## 1. Conventions

- Little-endian. `f32` is IEEE-754. Strings: `u8` length + UTF-8 (≤255), no NUL.
- `PROTO_VERSION = 1`. Incompatible change bumps it; new commands/events and new
  *trailing* fields do not. Unknown request → `ERR_UNKNOWN_MSG`; unknown event → ignored.
- The tables below are normative; `/protocol/vectors.json` pins the byte-level encoding
  and every codec (Rust, C, Python, TS) tests against it.

## 2. Transport and framing

```
wire  = COBS(frame) 0x00
frame = header(8) || payload(len) || crc16(2)
```
- COBS with `0x00` delimiter. Receiver resyncs by discarding to the next `0x00`.
- CRC-16/CCITT-FALSE (poly 0x1021, init 0xFFFF, no reflection, xorout 0) over
  `header || payload`, stored little-endian. Check value: `"123456789"` → `0x29B1`.
- Max payload 244 bytes. Bad COBS / CRC / length frames are dropped and counted
  (`stats.rx_bad_frames`). No NAK; the host retries on timeout.

Header: `ver u8 | kind u8 (0 req,1 resp,2 event) | msg u16 | seq u16 | len u16`.

Request/response: each request gets one response with the same `msg` and `seq`.
Response payload = `status u8` + body (body only when status = 0). Host timeout 250 ms,
3 retries; all commands are "set X to value" so retries are safe. First request MUST be
`GET_INFO`; the host refuses a device whose `proto_version` it does not support.

## 3. Commands

| ID | Name | Request | Response body |
|---:|------|---------|---------------|
| 0x0001 | `GET_INFO` | — | §3.1 |
| 0x0002 | `PING` | `nonce u32` | `nonce u32, uptime_ms u32` (renews host lease) |
| 0x0003 | `SET_MODE` | `mode u8` (0 OFF,1 WORK,2 GAME) | — |
| 0x0004 | `SET_BRIGHTNESS` | `permille u16` | `applied u16` (thermal clamp is not an error) |
| 0x0005 | `SET_DIMMING` | `permille u16` (1000 = near blackout) | `applied u16` |
| 0x0006 | `SET_PANEL_POWER` | `on u8` | — |
| 0x0007 | `SET_VIDEO_FORMAT` | `fmt u8` (0 auto,1 2D,2 SBS) | — |
| 0x0008 | `SET_REFRESH_HINT` | `hz u16` | `accepted u8` |
| 0x0009 | `SET_EYE_OFFSETS` | `lx,ly,rx,ry i16` px | — |
| 0x000A | `GET_CALIBRATION` | — | calibration blob §4 |
| 0x000B | `IMU_ENABLE` | `enable u8, rate_hz u16` (0 = 400; clamped to 200..=400) | `actual_rate_hz u16` |
| 0x000C | `IMU_RECENTRE` | — | — |
| 0x000D | `SET_CALIBRATION` | blob §4 | — (RAM only) |
| 0x000E | `SAVE_CALIBRATION` | — | — (commit to flash) |
| 0x000F | `HOST_CLAIM` | `lease_ms u16` (0 = release) | — |

`SET_CALIBRATION`, `SAVE_CALIBRATION`, `HOST_CLAIM` extend the brief's list: saving
calibration to the device and the ownership rule are not expressible without them.

`mode` selects firmware-side stored defaults and thermal behaviour only; the host owns
mode logic. The device never changes mode on its own **except** in STANDALONE where it
runs GAME defaults (§5).

`SET_REFRESH_HINT`: the authoritative refresh is the DisplayPort mode the host OS sets;
the hint lets the bridge retime. `accepted = 0` → bridge cannot honour it.

### 3.1 `GET_INFO` body

```
proto_version u8 | fw_major u8, fw_minor u8, fw_patch u8 | serial str | hw_revision u8
panel_type str | panel_w u16 | panel_h u16 | caps u32
  caps: b0 IMU, b1 DIMMING, b2 TEMP, b3 BUTTON, b4 REFRESH_HINT, b5 PERSIST_CAL, b6 BLE_RING,
        b7 HW_EYE_OFFSETS (bridge applies the stored eye offsets in hardware)
state: mode u8 | brightness u16 | dimming u16 | panel_on u8 | imu_enabled u8
       temp_c_x10 i16 (0x7FFF unavailable) | video_setting u8 | video_detected u8
       (0 none,1 2D,2 SBS) | host_owned u8 | ring_connected u8
stats: rx_bad_frames u32 | uptime_ms u32 | reset_reason u8 (0 power,1 wdt,2 brownout,3 sw)
```

## 4. Calibration blob and flash layout

Blob (`calib_version = 1`): `calib_version u8 | flags u8 (b0 valid) | generation u32 |
left_x,left_y,right_x,right_y i16×4 (±200) | ipd_mm_x10 u16 | dim_curve_n u8 (2–16) |
(in_permille u16, out_permille u16)×n | note str (≤48)`. Dim curve is piecewise linear,
inputs strictly increasing, 0 and 1000 are both clamp ends. ≤ 244 bytes by construction.

Flash: two 4 KiB sectors, A/B ping-pong. Record: `"GLCL" | record_version u16 |
generation u32 | length u16 | blob | crc32`. Boot picks the valid record with the higher
generation; else factory defaults and `valid = 0`. Save writes the *other* sector.

**Who applies the offsets.** If `caps.HW_EYE_OFFSETS` is set the bridge applies them (so they also work
in STANDALONE) and the host compositor must not shift the image again. If it is clear (the stub, and
any bridge that cannot) the host compositor applies them in software; STANDALONE then has no
per-eye alignment. Exactly one side applies them. `TODO(datasheet)`: which applies to the real bridge.

Host mirror `<config>/glasses/calibration/<serial>.json`. On connect the newer
`generation` wins and is copied the other way.

## 5. Ownership rule and STANDALONE behaviour

The firmware is in **HOSTED** state only while it holds a valid host lease:
`HOST_CLAIM(lease_ms)` starts/renews it; any `PING` renews it; expiry (or
`HOST_CLAIM(0)`, or USB suspend) returns to **STANDALONE**.

| State | Ring/button event | Firmware | Host |
|-------|-------------------|----------|------|
| HOSTED | any | forwards as `RING_EVENT`/`BUTTON`, **never** acts | acts via mapping |
| STANDALONE | any | acts via flash mapping | n/a |

**Handover is bounded.** `HOST_CLAIM` leases are clamped to 800 ms (`LEASE_MAX_MS`) and the firmware
checks the lease every 50 ms *and* at the moment each event or request arrives, so after a host
vanishes STANDALONE takes over in under 1 s (measured 803 ms in the simulator); USB unplug or suspend
takes over immediately. An expired lease is not revived by a late `PING`. The host keepalive must be at
most half the lease (config default: lease 800 ms, keepalive 200 ms). The decision for each ring/button
event is taken once, under the device lock: forwarded to the host XOR acted on, never both.

**Boot.** STANDALONE must be usable within 3 s of power (ROM + bootloader ~0.4 s estimated, app side
the rest). The remembered dimming and brightness are applied while the panel is still dark, then the
panel powers on, then the video format goes to auto; BLE/ring reconnect starts afterwards and never
blocks this.

**Storage.** Calibration and settings (dimming, mappings) live in a dedicated flash partition as A/B
records (CRC committed last), see `firmware/components/glasses_core/include/gl_store.h`. Settings are
written 2 s after the last change; unusable stored data yields defaults and one `FAULT` (code 5).

Exactly one side acts on any event. If the ring is *also* a host HID device, the host
de-duplicates (same event kind within 60 ms across sources → second dropped) and
prefers the glasses-forwarded source.

STANDALONE defaults: GAME settings, last dimming remembered (flash), video format auto.
Default ring mapping (flash, editable via GATT): tap = cycle dimming (0/33/66/100 %),
double tap = toggle 2D/SBS, swipe = brightness ±10 %, long press = sleep/wake panel.
No 3DoF anchor without a host.

## 6. Events (kind = 2, no response)

| ID | Name | Payload |
|---:|------|---------|
| 0x0101 | `BUTTON` | `action u8` (0 press,1 release,2 click,3 double,4 long), `ts_ms u32` |
| 0x0102 | `THERMAL_WARNING` | `temp_c_x10 i16, level u8 (0 clear,1 reduced,2 critical), cap_permille u16` |
| 0x0103 | `FAULT` | `code u16, detail u32` (1 panel,2 bridge,3 dimmer,4 imu,5 flash,6 wdt) |
| 0x0104 | `VIDEO_FORMAT_CHANGED` | `detected u8, width u16, height u16, hz u16` |
| 0x0105 | `RING_EVENT` | `kind u8, ts_ms u32` — kinds: 0 tap,1 double tap,2 long press,3 swipe next,4 swipe prev, 5 long press release, 6 press down, 7 press up (5-7 added in 1.1, hosts ignore unknown kinds). See `ring.md` |
| 0x0106 | `IMU_SAMPLE` (**simulator only**) | same body as HID report |

Button→ring-kind mapping in firmware: click = tap, double = double tap, long = long press.
Classification thresholds (compile-time): double window 300 ms, long press 600 ms.

Thermal levels: 0 clear, 1 reduced, 2 critical, 3 **shutdown** (panel off above limit + 10 C, back below limit - 5 C at minimum brightness, then stepped up, never straight to full; the panel cannot be switched on meanwhile: `SET_PANEL_POWER(on)` answers THERMAL).

Thermal policy: above `thermal_limit_c` (configurable, default 45 °C) brightness cap is
reduced in 10 % steps every 5 s, `THERMAL_WARNING` sent on every level change; cap
lifted with 3 °C hysteresis.

## 7. Orientation HID report

Separate HID interface, Report ID 1, 400 Hz (200..=400, see IMU_ENABLE) while `IMU_ENABLE(1)`:
`id u8=1 | qw,qx,qy,qz i16 (value/32767) | ts_us u16 (wrapping) | accuracy u8 | seq u8`
(13 bytes). BNO086 game rotation vector (no magnetometer). Frame: +X right, +Y up, +Z
toward wearer; mounting rotation is a host config constant. Host renormalises, applies
its own recentre (authoritative for rendering) and drift correction.

## 8. Simulator transport

`127.0.0.1:47800`, identical byte stream. IMU is delivered as `IMU_SAMPLE` events.
Debug-only messages `0x7F00–0x7FFF` (force thermal, drop connection, claim/release ring,
inject ring event, simulate console mode) are answered `ERR_UNKNOWN_MSG` by real firmware.

| ID | Name | Payload |
|---:|------|---------|
| 0x7F01 | `SIM_RING_EVENT` | `kind u8` — behaves as if the ring sent it |
| 0x7F02 | `SIM_SET_TEMP` | `temp_c_x10 i16` |
| 0x7F03 | `SIM_SET_VIDEO` | `detected u8, width u16, height u16, hz u16` |
| 0x7F04 | `SIM_LEASE_EXPIRE` | — (force STANDALONE now) |

## 9. BLE (firmware)

The glasses are the BLE **central** for the ring and the **peripheral** for a phone settings app.

- **Ring** (central): the custom ring service in `ring.md` (events, battery, version, config) with
  bonding and a 60 s pairing window; or any bonded HID-over-GATT remote through a learned usage table.
  Pairing: LE Secure Connections only (legacy pairing is compiled out), Just Works restricted by the
  pairing window (hold the glasses button 5 s, API `ring_pairing`, or the phone control below). Result
  notices: "Ring paired: <name>" / "Ring pairing failed: <reason>" / "Ring forgotten" go to the host
  overlay (RING_STATUS event); in STANDALONE the picture dips (1 pulse = window open, 2 = success,
  3 = failure, 1 long = forgotten). Forget: hold the glasses button 10 s, `glassesctl ring forget`, or the
  phone control.
- **Settings service** `F10D0101-3967-461D-8691-AF2A818251BC` (phone): mode `u8`, dimming `u16`,
  brightness `u16`, video_format `u8` (read always; write only in STANDALONE, ATT error 0x80 while HOSTED);
  ring_state (read: GET_RING body), ring_pair (write 1/0), ring_forget (write), ring_map (write
  `kind,action`), hid_learn (write target or 255). Every write needs an encrypted link.
- **Mapping table** in flash (A/B store, `gl_store.h`): ring kind -> action, action in {none,
  cycle_dimming, toggle_video, brightness_up, brightness_down, sleep_wake}; plus the HID usage table
  (up to 16 entries) and the bonded ring identity.

Requests/events added for this (§3, §6): `RING_PAIRING 0x0010`, `RING_FORGET 0x0011`, `GET_RING 0x0012`,
`SET_RING_MAPPING 0x0013`, `GET_RING_MAPPING 0x0014`, `RING_LEARN 0x0015`, `GET_HID_MAP 0x0016`,
`CLEAR_HID_MAP 0x0017`, event `RING_STATUS 0x0107`; simulator-only `SIM_RING_PACKET 0x7F05`,
`SIM_RING_PEER 0x7F06`, `SIM_HID_REPORT 0x7F07`. `RING_STATUS` / `GET_RING` body:
`state u8, battery u8 (255 unknown), reason u8, window_s u8, name str` with states 0 none, 1 searching,
2 connecting, 3 connected, 4 pairing open, 5 paired, 6 pair failed, 7 forgotten, 8 incompatible,
9 HID learned, 10 HID learn failed; reasons 1 timeout, 2 auth failed, 3 window closed, 4 incompatible,
5 bond lost, 6 table full. Byte-exact examples are in `vectors.json`.
