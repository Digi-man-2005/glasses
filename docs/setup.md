# Setup (M1)

## Host (macOS, Windows)
```
rustup default stable
cargo build --workspace            # real USB/HID transports (feature `hardware`)
cargo build -p glassesd --no-default-features   # simulator-only daemon
cargo test --workspace
```

## Run against the simulator
```
cargo run -p glasses-sim -- --port 47800        # console: ring tap|double|long|next|prev, temp 52, video sbs, unplug, status
export GLASSES_CONFIG_DIR=$(mktemp -d)   # REQUIRED for development builds: see "Development safety" below
cat > glassesd.toml <<EOT
[device]
sim_addr = "127.0.0.1:47800"
EOT
cargo run -p glassesd -- --config glassesd.toml
# the token is created in $GLASSES_CONFIG_DIR/token on first start (mode 0600); glassesctl finds it there
cargo run -p glassesctl -- status
cargo run -p glassesctl -- mode game
cargo run -p glassesctl -- card "Hello" "from the API" --ttl 5000
```
Config dir: macOS `~/Library/Application Support/glasses`, Windows `%APPDATA%\glasses`, Linux `~/.config/glasses`
(override with `config_dir` in the TOML). Unknown TOML keys are errors.

## Firmware core tests (no ESP-IDF needed)
```
make -C firmware test        # builds with ASan+UBSan, checks against protocol/vectors.json
```

## Firmware build (ESP32-S3, compile only)
ESP-IDF v5.3.2 with cmake and ninja on PATH:
```
. $HOME/esp/esp-idf/export.sh
cd firmware && idf.py set-target esp32s3 && idf.py build
```
Real drivers are not written: panel, bridge, dimming driver and BNO086 are stubs (`TODO(datasheet)`),
USB VID/PID are placeholders (`TODO(vid-pid)`), BLE UUIDs are placeholders (`TODO(uuid)`).

## Regenerating shared vectors
`UPDATE_VECTORS=1 cargo test -p glasses-proto` rewrites `protocol/vectors.json`; the C header is
generated from it by `tools/gen_c_vectors.py` (the Makefile does this automatically).

## Development safety

No binary may start the daemon or touch your real config directory during development or tests unless you ask for it:

* `--version` and `--help` (also `-V`, `-h`) exit before any other startup work: no config read, no token, no socket, no window, no files.
  A test per binary proves it (`startup_safety.rs`).
* `GLASSES_CONFIG_DIR` overrides the config directory (token, config file, portal tokens, display journal). Use a temporary one for all development runs.
* A `glassesd` built by cargo (run from `target/debug` or `target/release`) **refuses to start** when it would use the real config directory
  (no `GLASSES_CONFIG_DIR`, no `config_dir` in the config file). Override with `--use-real-config` when you mean it. Installed/packaged binaries are not affected.
  The read-only commands `--list-displays` and `--restore-display` are always allowed.
