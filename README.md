# Dual-mode binocular micro-OLED glasses: software stack

One pair of glasses, two modes:

- **WORK**: sharp head-locked virtual monitors plus assistant overlay cards, comfortable for long sessions.
- **GAME**: lowest latency; the compositor steps out of the video path. Optional 3DoF screen anchor.

Two setups:

- **HOSTED**: plugged into a Mac, Windows PC or Linux machine running `glassesd` (full features).
- **STANDALONE**: plugged into a console through an HDMI-to-USB-C dock, no host software; ring and button
  still control dimming, brightness, 2D/side-by-side and sleep.

**Status: milestone M1 done** (protocol, simulator, daemon, firmware skeleton). Nothing has run on real hardware yet.
Panel, bridge, dimming driver and IMU drivers are stubs (`TODO(datasheet)`). See `docs/architecture.md`.

## Layout

| Path | What |
|---|---|
| `protocol/` | normative spec (`spec.md`), shared test vectors (`vectors.json`), Rust codec crate |
| `firmware/` | ESP32-S3 firmware: portable C core (unit-tested on the host) + ESP-IDF glue |
| `host/core/` | `glassesd` daemon (device, modes, calibration, IMU, overlay, JSON-RPC API) |
| `host/cli/` | `glassesctl` |
| `sim/` | mock glasses device speaking the real protocol over TCP |
| `host/compositor/`, `tools/calibration/`, `sdk/` | planned (M2 onwards) |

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

## Firmware (ESP32-S3, compile only so far)

Needs ESP-IDF 5.3 with `cmake` and `ninja` on PATH. **Source `export.sh` in the same shell first**:

```sh
. $HOME/esp/esp-idf/export.sh
cd firmware && idf.py set-target esp32s3 && idf.py build
```

## Docs

- [Architecture](docs/architecture.md)
- [Protocol specification](protocol/spec.md)
- [Setup](docs/setup.md)
- [Troubleshooting](docs/troubleshooting.md)
