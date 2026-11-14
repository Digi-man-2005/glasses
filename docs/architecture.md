# Architecture (draft v1, for approval)

## 1. System overview

One device, two modes, two setups.

```
 HOSTED                                         STANDALONE
 ┌──────────────┐  DP Alt Mode video            ┌────────┐ HDMI ┌──────────┐ USB-C
 │ Mac/Win/Linux│──────────────┐                │ Console│─────▶│ powered  │───────┐
 │  glassesd    │  USB2 (CDC,  │                └────────┘      │ dock     │       │
 │  compositor  │  HID, audio) │                                └──────────┘       │
 │  assistant   │──────────┐   │                                                   │
 └──────────────┘          ▼   ▼                                                   ▼
                        ┌─────────────────────────────────────────────────────────────┐
   ring ──BLE──────────▶│ glasses: USB hub → ESP32-S3 (CDC, HID IMU, BLE) + USB audio │
                        │ display bridge (2D→dup / SBS) → 2 micro-OLED, EC dimming    │
                        └─────────────────────────────────────────────────────────────┘
```

The glasses have no application CPU. All apps, rendering, capture and the AI assistant run on the host.
The ESP32-S3 is a control plane only; video never passes through it.

## 2. Components and ownership

| Component | Language | Responsibility |
|---|---|---|
| `/firmware` | C, ESP-IDF, TinyUSB, NimBLE | USB composite (CDC control + HID IMU), BLE ring + settings GATT, protocol, ownership lease, STANDALONE behaviour, thermal policy, calibration flash. Hardware behind `PanelDriver`, `BridgeDriver`, `DimmingDriver`, `ImuDriver` (+temp, store), each with a stub; `TODO(datasheet)` markers, no invented register values. |
| `/protocol` | Rust crate + markdown | `spec.md` (normative), `vectors.json` (byte-level vectors for every codec). |
| `/host/core` (`glassesd`) | Rust, tokio | Device supervision, mode manager, input mapping, calibration store, IMU pipeline, overlay model, JSON-RPC API. |
| `/host/compositor` | Rust, wgpu, winit | Consumes `CompositorCmd` stream from the daemon; SBS renderer, capture, overlay drawing, anchor reprojection. Not started. |
| `/host/cli` (`glassesctl`) | Rust | Thin API client. |
| `/sim` | Rust | Mock device speaking the real byte stream over TCP, plus console (ring, thermal, video source). Preview window comes with the compositor (M2). |
| `/sdk/python`, `/sdk/ts` | Python, TS | API clients and examples. Not started. |

## 3. Key design decisions

1. **The daemon never sits in the game video path.** In GAME the default renderer path is `Passthrough`: the game renders to the glasses' display directly (0 ms added). The compositor only runs for WORK, for the optional 3DoF anchor (capture + reproject, <8 ms budget, measured and logged), and for on-demand overlays.
2. **Video format is a bridge setting, display mode is an OS setting.** `SET_VIDEO_FORMAT` (auto/2D/SBS) configures the bridge. The OS mode (3840x1080 or 1920x1080 etc.) is set by a `DisplayController` backend using only modes the EDID advertises (CoreGraphics / DisplayConfig / DRM-KMS, behind a trait; none implemented yet, only a stub and a test fake). In AUTO the daemon follows `VIDEO_FORMAT_CHANGED`.
3. **Ownership lease.** `HOST_CLAIM(lease_ms)` plus `PING` keepalives (defaults: 500 ms keepalive, 2 s lease). While leased the firmware forwards ring/button events and never acts. When the lease lapses (daemon crash, unplug, suspend) the firmware drops to STANDALONE (GAME defaults, remembered dimming, auto video) and acts itself. A lease cannot be "half held", so one event is acted on by exactly one side. Host side also de-duplicates the same gesture arriving from two sources (glasses-forwarded vs ring-as-HID) inside 60 ms and ignores the HID path while the ring is paired to the glasses.
4. **Mode manager is pure.** `begin(target)` returns an ordered step plan; the executor runs it under a 2 s budget; failure rolls back to the previous bundle; state commits only on success. Transitions: OFF→WORK, WORK↔GAME, any→OFF. Bundles (refresh, dimming, brightness, video format, renderer, IMU, audio) are TOML-overridable per key.
5. **Hot-plug.** A supervisor loop (`Connector` trait) connects, handshakes (`GET_INFO`, version check), claims, syncs calibration, re-applies the mode that was active before an unplug, and reconnects with backoff. Calls while unplugged fail with a clear error.
6. **Calibration is per device serial.** Offsets and dimming curve live in firmware flash (A/B sectors, generation, CRC-32) and mirror to `<config>/glasses/calibration/<serial>.json`. On connect the higher generation wins in either direction. Offsets are applied to everything the compositor draws; STANDALONE keeps them because the bridge/firmware holds them.
7. **IMU is GAME-only and opt-in.** Sensor stays off in the default game path. Pipeline: mount rotation → host recentre (authoritative) → one-euro filter (hemisphere-safe) → slow stillness yaw creep (gyro-only sensor, no magnetometer, so yaw drifts; creep toward current gaze only when still and within a window). Orientation arrives over HID (200 Hz); the simulator uses an event instead.
8. **Local API is a trust boundary.** WebSocket on 127.0.0.1, token auth (0600 file), connections carrying an `Origin` header are refused (blocks hijacking from web pages), 4 MiB message cap, no telemetry, no outbound network, cards carry inline base64 images only (the daemon never fetches URLs).
9. **Format mismatch guard.** Forcing the bridge to a format the source is not sending breaks the picture (SBS forced on a 2D source: each eye sees half the frame; 2D forced on SBS: both eyes see the whole side-by-side frame). `set_video_format` refuses such a request unless `force=true`. A mismatch that arises another way (a mode bundle forcing SBS before the source catches up, or the source changing underneath) is tolerated for `device.mismatch_grace_ms` (default 1.5 s) and then raises a `video_mismatch` event, an overlay toast and a log warning; `video_mismatch_cleared` follows when it resolves. `get_status` always shows the current mismatch. AUTO and "no signal" never count as a mismatch.
10. **Compositor is its own process and an API client** (`/host/compositor`). It follows `glassesd` through the local API (a `get_compositor_state` snapshot on connect, then `compositor` notifications), so the daemon can stay headless (CI, hosts without a GPU) and the compositor can crash or restart without losing device ownership. It sends frame stats back, which show up in `get_status`. See `docs/compositor.md`.
11. **Exactly one side applies per-eye offsets.** `caps.HW_EYE_OFFSETS` says the bridge does; otherwise the compositor shifts each eye in software (clipped to its half). Offsets are saved on the device and mirrored on the host, newer generation wins.
12. **Optical correction is a hook, not data.** One mesh pass per eye (distortion mesh + per-channel scale) from a file; identity by default and bit-exact. The real lens numbers come from the optical designer.
13. **Capture is behind a trait with the privacy rules in one place** (`host/compositor/src/capture`). Only sources assigned to a monitor are captured, never the glasses' display or the compositor's own windows, and frames live in memory only. A missing permission shows an on-screen notice instead of a black monitor. See `docs/work-mode.md`.
14. **WORK content is resampled once per monitor, then copied to both eyes.** Lanczos-3 (or an exact 1:1 copy) writes each monitor at its final pixel size; both eyes blit it; the alpha overlay is composited per eye with disparity, burn-in shift and dimming; offsets and optics then apply as for any content.
15. **Layouts are in degrees, pixels come from a configurable panel FOV** (derived targets, flagged as such, until measured values exist).
16. **Platform code behind traits**: `DisplayController`, `AudioController`, `Connector`, `InputSource`; the capture backends will follow the same pattern in M3.

## 4. Data flow

```
ring ─BLE─▶ firmware ─HOSTED: RING_EVENT (CDC)─▶ glassesd ─▶ InputRouter(dedupe) ─▶ Mapping ─▶ Action
                      └STANDALONE: acts itself                     ▲                                 │
ring-as-HID ─▶ HidRingSource ──────────────────────────────────────┘      API inject_input ─────────┘
assistant ─WS JSON-RPC─▶ glassesd ─▶ OverlayState ─▶ CompositorCmd::Overlay ─▶ compositor ─▶ SBS frame ─▶ display
```

Compositor interface (`CompositorCmd`): Renderer path, Offsets, Overlay snapshot, Layout, Orientation, Recentre, FocusMonitor, Calibration pattern, OutputSbs.

## 5. Latency budgets and how they're verified

| Budget | Mechanism | Verified by |
|---|---|---|
| GAME default adds 0 ms | compositor out of the path | by construction; document |
| Anchored < 8 ms | capture→reproject→present timestamps | frame-time log in compositor (M4); needs real hardware for end-to-end |
| Card update < 50 ms | daemon time from API receive to `CompositorCmd` push is measured and warned on | integration test (daemon side only; render time is M3) |
| Mode switch < 2 s | executor timeout + rollback | integration test against simulator (real display/bridge timing needs hardware) |
| STANDALONE ready < 3 s | firmware boot defaults, no host wait | hardware only |

## 6. Testing strategy

- Unit: protocol codecs and vectors, mode state machine, input mapping and dedupe, calibration maths and store, IMU filter, overlay model, config.
- Firmware core in portable C (framing, calibration, ownership/standalone policy, thermal) compiled and run on the host against the same `vectors.json`; ESP-IDF glue (TinyUSB, NimBLE, drivers) can only be verified on hardware.
- Integration: `glassesd` + simulator over TCP (hot-plug, ownership, mode switch, calibration sync both directions, API auth and methods). CI runs these with no hardware.

## 7. Known limits and risks

- USB CDC (`serialport`) and HID orientation (`hidapi`) are implemented behind the `hardware` cargo feature and the `Connector` trait, but have never run against a real device. Ring-as-HID is still a stub because the ring's HID format is unspecified (`RING_CONNECTION`).
- macOS exposes only EDID-advertised modes; if the production panel's EDID omits a needed refresh, the host cannot force it.
- BNO086 game rotation vector has no yaw reference: drift correction can only hide drift, not remove it.
- HDCP is handled by dock and bridge hardware; some console content will blank without HDCP-capable hardware. Documented, not solved in software.
- Dimming/brightness/refresh behaviour on the real panel and bridge is unknown until the datasheets are wired in.

## STANDALONE console mode and the ring (M5)

* The glasses control firmware (`firmware/`) works without a host: remembered dimming (A/B flash store, power-loss
  safe), auto video format, ring/button input acted on locally, usable within 3 s of power. When a host claims
  ownership over USB the firmware forwards events instead; on host loss it takes over within 1 s, and every
  event is handled exactly once. See `protocol/spec.md` §5 and `docs/m5-design.md`.
* The ring (`protocol/ring.md`) is our own BLE device: gestures are recognised on the ring and the glasses (BLE
  central) receive numbered events; bonding uses LE Secure Connections with a 60 s pairing window. Any BLE HID
  remote also works through a learned usage table. Portable C for both ends lives in `common/ring_core/`; the stand-in
  ring firmware is `firmware/ring/`.
* First contact with real hardware: `docs/bringup.md`.
