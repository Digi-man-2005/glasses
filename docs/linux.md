# Linux

**Status: built and unit-tested, never run on a real Linux desktop.** The capture and display code compile in CI and the
parsing/logic is tested against fixtures; nobody has yet watched it work on a real session. The VM smoke test at the end
exists to change that.

## What works where

| Part | How | Notes |
|---|---|---|
| Daemon, CLI, simulator | plain Rust, USB through `serialport`/`hidapi` | needs the udev rule to talk to the glasses without root |
| Compositor window | winit (Wayland or X11) + wgpu (Vulkan) | needs a Vulkan driver (Mesa) |
| Screen capture | xdg-desktop-portal ScreenCast + PipeWire (`--features linux-capture`, on in the tarball) | the system dialog asks what to share; the choice is remembered |
| Display identification | `/sys/class/drm` + EDID | the glasses' display is found by its EDID name |
| Display mode changes | the session's own tool: X11 `xrandr`, wlroots `wlr-randr`, KDE `kscreen-doctor` | **GNOME on Wayland can list but not switch**: set the mode in Settings > Displays; the daemon says so |

## Install

```sh
tar xzf glasses-<version>-linux-<arch>.tar.gz && cd glasses-*
./install.sh --udev        # per-user install, user service for the daemon, udev rule (asks for sudo)
```

`glassesctl` and `glasses` (the compositor) land in `~/.local/bin`. Remove with `./install.sh --remove`.
Needed packages: `pipewire`, `xdg-desktop-portal` plus the backend for your desktop (`xdg-desktop-portal-gnome`, `-kde`, `-wlr`).

## Using capture

* `glassesctl source 0 display:0` shows **a screen** and `glassesctl source 0 window:portal` shows **a window**; either opens the system
  picker. Pick the computer's screen or window, not the glasses' own display: that is refused ("capturing it would show the picture
  inside itself"). With a restore token the picker is not shown again; delete `~/.config/glasses/portal_tokens.json` to be asked again.
* A cancelled picker is reported on the glasses ("screen sharing was cancelled") and not reopened for a minute.
* Games: borderless-windowed only, as on every platform.

## Not done (future work)

* **True DRM/KMS mode setting** (atomic, for a kiosk box with no desktop). It only works when nothing else owns the display device, and
  our compositor window needs a display server anyway, so it is not a goal now.
* GNOME Wayland mode switching (needs the Mutter DisplayConfig D-Bus API).
* DMA-BUF capture (zero copy); today frames arrive as shared memory and are copied once.

## Smoke test in a free UTM Ubuntu VM on a Mac (capture + daemon only)

The goal is a 20-minute check that the daemon runs and that portal capture shows a window. No glasses are involved (the simulator stands in).

1. Install **UTM** (https://mac.getutm.app, free). Download **Ubuntu 24.04 Desktop** for ARM64 (an Apple Silicon Mac) or x86_64 (an Intel Mac).
   Create a VM with *Virtualize* > *Linux*, 4 GB RAM, 4 CPUs, 40 GB disk, and install Ubuntu (default GNOME on Wayland is what we want to test).
2. In the VM, install the tools:
   ```sh
   sudo apt update
   sudo apt install -y build-essential curl git pkg-config libudev-dev libpipewire-0.3-dev libspa-0.2-dev clang libclang-dev \
        libwayland-dev libxkbcommon-dev libx11-dev mesa-vulkan-drivers xdg-desktop-portal xdg-desktop-portal-gnome pipewire
   curl https://sh.rustup.rs -sSf | sh -s -- -y && . ~/.cargo/env
   ```
3. Get the code and build (about 10 to 15 minutes; the CI tarball is x86_64 only, so build from source on an Apple Silicon VM):
   ```sh
   git clone https://github.com/Digi-man-2005/glasses && cd glasses && git checkout m6   # or main once merged
   cargo build --release -p glassesd -p glassesctl -p glasses-sim
   cargo build --release -p glasses-compositor --features linux-capture
   ```
4. **Daemon test** (three terminals in the VM):
   ```sh
   ./target/release/glasses-sim --port 47800                       # 1: the mock glasses
   export GLASSES_CONFIG_DIR=$(mktemp -d)                             # required for a cargo-built daemon
   printf '[device]\nsim_addr = "127.0.0.1:47800"\n' > /tmp/g.toml
   ./target/release/glassesd --config /tmp/g.toml                   # 2
   ./target/release/glassesctl status                               # 3: expect "connected": true, mode work
   ./target/release/glassesctl display                              # lists the VM's displays (names come from EDID)
   ./target/release/glassesctl thermal && ./target/release/glassesctl burn-in
   ```
5. **Capture test**: open any window (for example the terminal or the Files app) and run
   ```sh
   ./target/release/glassesctl source 0 window:portal
   ./target/release/glasses-compositor --preview
   ```
   The system's share dialog appears: choose that window. Expected: the preview window shows it (both eyes), a red **CAPTURING** badge is visible,
   and `./target/release/glassesctl status` shows `capture.backend: "linux-portal"` with an active source. Try cancelling the dialog once: expect a message on
   screen and no dialog loop. Then pick **the screen** with `source 0 display:0` and check it works too (you will see the preview inside itself; that is fine).
6. **Send back**: whether steps 4 and 5 behaved as described; the output of `glassesctl status` after step 5; any error text from the terminals; `echo $XDG_SESSION_TYPE $XDG_CURRENT_DESKTOP`.

Known VM limits: the VM's virtual GPU may be slow (software Vulkan), the display has no EDID name that matches the glasses, so no mode change is attempted (that is expected).
