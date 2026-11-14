# Dual-mode binocular micro-OLED glasses: software stack

One pair of glasses, two modes:

- **WORK**: sharp head-locked virtual monitors plus assistant overlay cards, comfortable for long sessions.
- **GAME**: lowest latency; the compositor steps out of the video path. Optional 3DoF screen anchor.

Two setups:

- **HOSTED**: plugged into a Mac, Windows PC or Linux machine running `glassesd` (full features).
- **STANDALONE**: plugged into a console through an HDMI-to-USB-C dock, no host software; ring and button
  still control dimming, brightness, 2D/side-by-side and sleep.

**Status:** M1-M5 are done and merged (protocol, simulator, daemon, compositor, WORK mode, GAME mode with the 3DoF anchor, safe display
control, STANDALONE console mode, the ring, flash store); M6 (burn-in for the monitors, thermal handling, Linux, packaging) is in progress.
**Nothing has run on real glasses yet**: the panel, bridge and dimming drivers are stubs (`TODO(datasheet)`); the ESP32-S3 board, the BNO086 and the ring
are being brought up with `docs/bringup.md`. See `docs/architecture.md` and the user guide, `docs/user-guide.md`.

## Layout

| Path | What |
|---|---|
| `protocol/` | normative spec (`spec.md`), shared test vectors (`vectors.json`), Rust codec crate |
| `firmware/` | ESP32-S3 firmware: portable C core (unit-tested on the host) + ESP-IDF glue |
| `host/core/` | `glassesd` daemon (device, modes, calibration, IMU, overlay, JSON-RPC API) |
| `host/cli/` | `glassesctl` |
| `sim/` | mock glasses device speaking the real protocol over TCP |
| `host/compositor/` | `glasses-compositor`: side-by-side renderer, preview window, test patterns, optics hook |
| `tools/calibration/`, `tools/optics/` | `glasses-calibrate` alignment tool; optics files (identity + TEST warp) |
| `sdk/python/` | async Python client + examples (assistant card, ticker, mode toggle) |
| `common/ring_core/` | portable C shared by the glasses firmware and the ring firmware (ring protocol, gestures) |
| `packaging/` | macOS app/dmg, Windows installer, Linux tarball scripts (`docs/packaging.md`) |
| `sdk/ts/` | planned |

## Install

See `docs/user-guide.md` and `docs/packaging.md`. From source:

## Build and test (macOS, Windows, Linux)

```sh
cargo build --workspace
cargo test --workspace
make -C firmware test        # C core vs protocol/vectors.json, with ASan/UBSan (macOS/Linux)
```

## Try it with the simulator

```sh
export GLASSES_CONFIG_DIR=$(mktemp -d)              # development runs never touch your real config directory
cargo run -p glasses-sim -- --port 47800            # terminal 1: mock glasses (type `help`)
cp glassesd.example.toml glassesd.toml              # set sim_addr = "127.0.0.1:47800"
cargo run -p glassesd -- --config glassesd.toml     # terminal 2 (a cargo-built daemon refuses to start without GLASSES_CONFIG_DIR)
# the token is in $GLASSES_CONFIG_DIR/token; glassesctl and the compositor find it through the same variable
cargo run -p glassesctl -- status                   # terminal 3
cargo run -p glassesctl -- mode game
```

## Compositor preview (macOS/Windows)

```sh
cargo run -p glasses-compositor -- --preview      # with glasses-sim + glassesd running
cargo run -p glassesctl -- pattern crosshair      # also: vertical colorbars text checker black pacing off
cargo run -p glassesctl -- offset left 3 -2       # per-eye pixel offsets, saved to device and host
```

See [docs/compositor.md](docs/compositor.md).

## Firmware (ESP32-S3, compile only so far)

Needs ESP-IDF 5.3 with `cmake` and `ninja` on PATH. **Source `export.sh` in the same shell first**:

```sh
. $HOME/esp/esp-idf/export.sh
cd firmware && idf.py set-target esp32s3 && idf.py build
```

## Docs

- [Architecture](docs/architecture.md)
- [Compositor, patterns, calibration](docs/compositor.md)
- [WORK mode: capture, monitors, overlay](docs/work-mode.md)
- [Python SDK](sdk/python/README.md)
- [Local API](protocol/api.md)
- [Protocol specification](protocol/spec.md)
- [Setup](docs/setup.md)
- [Troubleshooting](docs/troubleshooting.md)
