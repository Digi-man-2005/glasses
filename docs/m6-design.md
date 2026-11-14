# M6 design: burn-in for the monitors, thermal end to end, Linux, packaging

Status: **approved (answers in the PR) and implemented.** Deviations: burn-in WORK defaults are 10/30 min with a 75 % floor and a focus mode (your answers); Linux uses `ashpd` 0.14 + `pipewire` 0.10 behind `linux-capture`; DRM atomic / kiosk mode is future work; Windows installer is unsigned with a signing hook. Four parts, in this order, one branch (`m6`), one
draft PR, small commits, a report at the end:

1. thermal handling end to end (self-contained, fully testable with the simulator)
2. burn-in protection for the virtual monitors (whole frame, not just the overlay)
3. packaging and docs for macOS and Windows (Linux packaging follows part 4)
4. Linux: capture via PipeWire, display backend, CI

Also in this branch already: the compile-time pin guard for the ESP32-S3 (`firmware/main/pin_check.h`).

Honesty up front: I can run macOS here. Windows is only built and tested by CI. **Linux can only be
compile-checked and unit-tested against fixtures in CI; I cannot run it.** Anything about real micro-OLED
lifetime, real panel temperature, and real Linux sessions is unverified until hardware/a Linux box exists.

---

## 1. Thermal handling end to end

**Today.** The firmware lowers brightness in 10 % steps above 45 °C and sends `THERMAL_WARNING`; the host shows
one toast. Nothing else reacts, there is no persistent indicator, no telemetry, no hard stop, and the real
sensor is a stub.

**Design.**

* **Firmware (portable C, host-tested):**
  * a new level `SHUTDOWN` (3): above `limit + 10 °C` (default 55 °C) the panel powers off until the
    temperature falls below `limit - 5 °C`, then returns to the capped brightness (never straight to full);
    `THERMAL_WARNING` carries the new level (additive, ThermalLevel 3);
  * temperature is always readable: `GET_INFO` already has it; the host polls it every 5 s;
  * sensor: the real panel/bridge NTC is `TODO(hardware)`. As a labelled stand-in the ESP32-S3 **on-die**
    temperature sensor can feed `gl_temp_driver_t` (it measures the chip, not the panel, and says so in the log).
* **Host: a `ThermalPolicy` in the daemon (pure, unit-tested):**
  * inputs: firmware level/cap events, polled temperature; outputs: overlay indicator, status, API event, and
    actions;
  * **Reduced:** one toast, then a persistent small thermometer + "brightness limited to N %" in the overlay
    strip while it lasts; in GAME the refresh rate is capped at 90 Hz and the 3DoF anchor stays allowed;
  * **Critical:** refresh capped at 60 Hz, anchor refused/turned off (it adds work), strong notice;
  * **Shutdown:** "Glasses too hot: display off until they cool" shown on the host (the glasses panel is off);
  * **Recovery:** the previous refresh/bundle settings are restored in steps with hysteresis and a "back to
    normal" toast; the user's own settings are never lost (the policy remembers them and only caps).
  * every cap is configurable (`[thermal]`), and can be switched off for lab work.
* **Telemetry:** `get_status.thermal` always has temperature, level, cap, and the last 10 minutes of samples
  (for a graph later); new API `get_thermal`.
* **Tests:** the simulator already ramps temperature (`SIM_SET_TEMP`); scenario tests for ramp up, plateau,
  ramp down, hysteresis edges, shutdown and recovery, reconnect during a thermal event (the policy must
  re-derive, not forget), and that user settings survive a full cycle. C tests for the shutdown level.
* **Not verifiable without hardware:** real panel thermals, real sensor placement, how brightness and refresh
  actually change heat. The defaults are conservative guesses.

## 2. Burn-in protection for the virtual monitors

**Threat.** Micro-OLED with long-lived static content: menu bar, window chrome, text columns, bright white pages.
Today only the *overlay* has an orbit shift and idle dimming (`host/compositor/src/burnin.rs`).

**Three layers, all pure functions of time/content, testable without a GPU:**

1. **Whole-frame pixel orbit.** The composed monitors move too, not just the overlay: a slow orbit (default
   radius 3 px, 90 s per step, deliberately different phase from the overlay's), applied the same to both eyes
   so stereo alignment is untouched. In 1:1 mode the shift is a whole number of pixels, so text stays
   bit-exact; a few pixels of black appear at one panel edge. Tests: pixel-exact shift of 1:1 content, equal in both eyes.
2. **Static-region dimming.** A low-resolution tracker (32x18 blocks, sampled from the captured frames we already
   hold in memory, ~1 ms/frame) records how long each block has been unchanged. Blocks static for more than
   10 min fade toward 75 % brightness, and after 30 min toward a floor of 60 % (readable text; configurable, never
   below 40 %). Any change resets that block, recovery is smooth, the dim map is upsampled bilinearly so no block
   edges show. A small GPU pass applies it. Tests: tracker on synthetic frames (static region dims, moving
   region never does, recovery, a ticking clock only affects its own block); GPU result equals the CPU reference.
3. **Idle policy for the whole display.** No input and no meaningful change for 5 min: dim to 40 % over 8 s;
   after 15 min: black (and, with the daemon, ask the firmware to power the panel off); any input, ring/button event,
   API call or frame change wakes it instantly. "Meaningful change" = more than 2 % of blocks changed in a
   second, so a ticking clock does not keep the display lit. Video playback and games count as activity.

**Controls and visibility:** `[burn_in]` config, API `set_burn_in`, `glassesctl burn-in on|off|status`, status
shows orbit position, idle state and the share of dimmed blocks; a short notice when the idle policy kicks in.
Everything multiplies with the thermal cap and user brightness and is never applied during calibration or the
test patterns.

**Honest limits.** The right numbers depend on the real panel's burn-in behaviour, which nobody has measured; the
defaults are conservative and meant to be tuned. I cannot measure burn-in here.

## 3. Packaging and docs

**macOS.** A script assembles `Glasses.app` (compositor as the app, `glassesd` and `glassesctl` inside),
with `Info.plist` and the Screen Recording usage text, signs it with the identity in `GLASSES_SIGN_ID`
(hardened runtime), optionally notarizes with `notarytool` when `NOTARY_PROFILE` is set, and makes a `.dmg`.
* **Signing reality:** a Developer ID certificate and Apple notarization credentials are needed for a build other
  Macs will open without warnings; I cannot create those. Without them the script ad-hoc signs, and every
  rebuild resets the Screen Recording permission (macOS ties it to the signature). A stable local
  self-signed certificate (a helper script creates it in your keychain) keeps the permission across rebuilds on
  *your* Mac.
* `glassesd` runs as a login item (launchd agent) with the display-restore guard bundled.

**Windows.** An **Inno Setup** installer (per-user install, no admin, no driver: CDC and HID are built into
Windows), start-menu entries, a login startup entry for the daemon, uninstall that restores the display if
needed. Signing with `signtool` when a PFX is provided through CI secrets; unsigned otherwise (SmartScreen will warn).

**Linux** (after part 4): a tarball with a udev rule for the glasses' USB IDs and a systemd user unit.

**Release automation.** A tag `v*` runs a workflow that builds each platform's artifact and attaches it to a *draft*
GitHub release; it needs no secrets for unsigned builds. `--version` embeds `git describe`.

**Docs.** A real user guide (install, first run, permissions, WORK/GAME, the ring, burn-in and thermal
behaviour, troubleshooting), a CLI reference, a refreshed README and `docs/setup.md`.

## 4. Linux

**CI first.** Add an Ubuntu job (build, tests, software Vulkan for the GPU tests where available). Today Rust
CI runs only on macOS and Windows.

**Capture (PipeWire).** Via the xdg-desktop-portal ScreenCast interface: create session, pick monitor/window (the
portal shows its own picker; a restore token avoids re-asking), open the PipeWire remote, receive frames as shared
memory (DMA-BUF later). Privacy parity: only what the user picked, frames in memory only, our CAPTURING indicator
stays. The portal cannot exclude our own window, so the compositor refuses a source whose geometry matches the
glasses' display (feedback loop), and the user guide says to pick the game/desktop monitor.

**Display backend ("DRM").** Two layers:
* **Listing (universal, no dependencies):** read `/sys/class/drm` and parse EDID (monitor name, modes,
  refresh range, VRR capability), so the daemon identifies the glasses' display by EDID name like on macOS/Windows.
* **Setting modes:** a program cannot change a mode through DRM while a desktop compositor owns the device, so
  inside a normal session the change goes through the session itself: GNOME (Mutter D-Bus), KDE (`kscreen-doctor`),
  wlroots (`wlr-randr`), X11 (`xrandr`), chosen from the session type. **True DRM atomic mode setting** only works when
  nothing else holds the device (a kiosk/TTY box), and our compositor window needs a display server anyway, so I
  propose to **not** build it now. The same journal + guard + restore proofs as macOS apply (tests against a
  simulated backend; the real tools are never run in CI).

**New dependencies (need your OK, see questions).** `ashpd` (portal client over D-Bus) and `pipewire` (PipeWire
bindings; build needs `libpipewire-0.3-dev` and clang). The display part needs none (it shells out to the session's
own tools).

**Testing.** Fixture sysfs trees with real-format EDID blobs; recorded tool outputs; a fake portal/PipeWire source
for the capture pipeline. **None of this has run on a real Linux desktop** until someone does it.

## 5. Order and "done when"

Order: 1 thermal, 2 burn-in, 3 packaging macOS/Windows + docs, 4 Linux. Stop and report at the end.

Done when: simulator scenarios and unit tests for thermal and burn-in pass; whole-frame orbit and static dimming have
GPU-vs-CPU tests; macOS `.app`/`.dmg` builds and runs here (ad-hoc or self-signed), Windows installer builds in CI;
Linux builds and its fixture tests pass in CI; docs written; hardware/Linux/signing gaps listed in the report.

## 6. Questions for you

1. **Linux dependencies:** approve `ashpd` and `pipewire` (heavy: D-Bus stack, system libraries at build time)?
2. **Linux display:** OK to skip true DRM atomic mode setting (kiosk/TTY) and use sysfs/EDID listing plus the session's
   own tools to set modes? Or is a dedicated kiosk Linux box a goal that changes this?
3. **Do you have a Linux machine or VM** I can ask you to run a short test on at the end? Without one, Linux stays
   "compiles and passes fixture tests".
4. **macOS signing:** do you have an Apple Developer ID certificate and a notarization profile (or will you get one)?
   If not, I will ship ad-hoc/self-signed builds and the script that signs properly when credentials exist.
5. **Windows installer:** Inno Setup (my choice: one script, per-user, easy signing) rather than WiX MSI. OK? Do you
   have a code-signing certificate for CI?
6. **Burn-in defaults:** orbit radius 3 px, static dimming floor 60 %, idle dim 5 min / blank 15 min. Acceptable starting
   points (they are tunable)?
