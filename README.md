# Dual-mode binocular micro-OLED glasses: software stack

Open sourced

Software for AR glasses **Untested on hardware**

One pair of glasses, two modes:

- **WORK**: sharp head-locked virtual monitors plus assistant overlay cards, comfortable for long sessions.
- **GAME**: lowest latency; the compositor steps out of the video path. Optional 3DoF screen anchor.

Two setups:

- **HOSTED**: plugged into a Mac, Windows PC or Linux machine running `glassesd` (full features).
- **STANDALONE**: plugged into a console through an HDMI-to-USB-C dock, no host software; ring and button
  still control dimming, brightness, 2D/side-by-side and sleep.

**Status:** M1 and M2 done (protocol, simulator, daemon, firmware skeleton, compositor, test patterns, calibration);
M3 in review (WORK mode: capture, virtual monitors, overlay, Python SDK). Nothing has run on real glasses yet.
Panel, bridge, dimming driver and IMU drivers are stubs (`TODO(datasheet)`). See `docs/architecture.md`.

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
| `sdk/ts/` | planned |

## Build and test (macOS, Windows)

```sh
cargo build --workspace
cargo test --workspace
make -C firmware test        # C core vs protocol/vectors.json, with ASan/UBSan (macOS/Linux)
```

## Try it with the simulator

```sh
cargo run -p glasses-sim -- --port 47800            # terminal 1: mock glasses (type `help`)
cp glassesd.example.toml glassesd.toml              # set sim_addr = "127.0.0.1:47800"
cargo run -p glassesd -- --config glassesd.toml     # terminal 2
export GLASSES_TOKEN_FILE="$HOME/Library/Application Support/glasses/token"   # macOS; see docs/setup.md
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

