# Compositor, test patterns and calibration (M2)

`glasses-compositor` is a separate process. It connects to `glassesd` over the local API, follows
its state (mode, offsets, pattern, calibration) and draws the side-by-side frame: left half = left
eye, right half = right eye. Nothing is rendered without the daemon unless you pass `--no-daemon`.

## Run

```sh
cargo run -p glasses-sim                      # mock glasses (or real hardware later)
cargo run -p glassesd -- --config glassesd.toml
cargo run -p glasses-compositor -- --preview  # normal window, both eyes side by side, scaled
cargo run -p glasses-compositor -- --list-displays
cargo run -p glasses-compositor -- --display 1            # borderless full-screen on display 1
cargo run -p glasses-compositor -- --display "name part"  # or match by display name
```

Options: `--scale 0.5` (preview size), `--eye 1920x1080` (default: the device's panel size),
`--optics file.toml`, `--pattern name`, `--no-daemon`, `--exit-after SECS` (prints frame stats as JSON),
`--target-hz`, `--port`, `--token-file`.

Presentation is vsynced (`Fifo`). The window is hidden in full-screen when the compositor is not in
the video path (GAME passthrough, OFF) so the game owns the display.

## Test patterns

Switch with `glassesctl pattern <name|off>`, with the keyboard in the window, or with the ring
(swipe next/previous cycles while a pattern is shown).

| name | key | purpose |
|---|---|---|
| `crosshair` | 1 | per-eye crosshair, grid, rings and panel-edge frame (horizontal/vertical alignment) |
| `vertical` | 2 | dedicated vertical-alignment check: identical thin lines in both eyes must fuse into ONE line |
| `colorbars` | 3 | 8 bars + 16-step and continuous grey ramps |
| `text` | 4 | code-sized text 9-16 px, anti-aliased line and 1-bit crisp line per size, dark and light |
| `checker` | 5 | 64 px squares plus 1/2/4 px pixel checkers |
| `black` | 6 | solid black: unlit OLED pixels should look transparent |
| `pacing` | 7 | frame counter and a bar moving 8 px per frame; judder or tearing means missed vsync |

Patterns need the compositor in the video path (WORK mode). Keys: `P`/`Tab`/arrows cycle,
`0`/`Esc` off, `C` calibrate, `O` optics on/off, `Q` quit. WORK mode keys and flags are in `docs/work-mode.md`.

Note on text: the pattern text is rasterised without hinting (`fontdue`), so the anti-aliased line shows
the soft case; the 1-bit line shows what the panel can do at its best. Real WORK-mode text sharpness
comes from the OS capture (M3).

## Screenshots

Headless renders from the same renderer (`--screenshot`), not captures of a window. Left eye on the
left half, right eye on the right half.

| | |
|---|---|
| ![crosshair](images/pattern-crosshair.png) | `crosshair` (3840x1080, two 1920x1080 eyes) |
| ![text](images/pattern-text.png) | `text` sharpness chart, 9-16 px |
| ![calibration](images/calibration-view.png) | calibration view: moving eye in yellow, offsets and vertical error |
| ![vertical](images/calibration-vertical-check.png) | dedicated vertical-alignment check |
| ![identity](images/optics-identity.png) | optics identity (default) |
| ![warp](images/optics-test-warp.png) | optics TEST warp: barrel distortion and colour fringing (not lens data) |

## Per-eye offsets

`glassesctl offset left 3 -2` / `offset right 1 4` / `offset all lx ly rx ry` (add `--no-save` to
keep them live-only). They apply immediately and are saved to the device flash and the host mirror,
so they survive a daemon restart or replacing the device (the newer generation wins).

Who applies them? If the device advertises `caps.HW_EYE_OFFSETS` the bridge does, and the compositor
leaves the image alone; otherwise the compositor shifts each eye (clipped to its own half, vacated
pixels black). Exactly one side applies them. In 2D output the bridge duplicates the frame, so
software offsets cannot differ per eye and are not applied.

## Optical correction (hook)

A per-eye distortion mesh plus per-channel (R/G/B) scaling, loaded from a TOML file with
`--optics`. The default is identity (bit-exact pixels). **No lens values are included**: the real
numbers come from the optical designer. `tools/optics/identity.toml` is the identity file and
`tools/optics/test_warp.toml` is a deliberately strong TEST warp for checking the pass
(`glasses-compositor optics-gen-test out.toml [strength]` writes one). Format: see `src/optics.rs`.

Each eye's mesh is a `cols x rows` grid of source UVs spanning the eye's output rectangle; channel
`c` samples at `centre + (uv - centre) / scale_c`. Samples outside the source image are black.

## Calibration

Three ways, all driving the same daemon session:

1. **In the glasses window** (`C`): arrow keys nudge the highlighted (yellow) eye, `Shift` = 10 px,
   `Tab` switches eye, `V` shows the dedicated vertical check, `Enter` saves, `Esc` cancels.
2. **The ring**: swipe nudges, tap toggles axis, double tap switches eye, long press saves.
3. **`glasses-calibrate`** (tools/calibration): scriptable terminal tool (`l dx dy`, `r dx dy`, `eye`,
   `v`, `save`, `cancel`) or `glasses-calibrate --set lx,ly,rx,ry`.

Vertical error causes headaches fastest, so it is shown live and `save` warns when the two eyes'
vertical offsets differ by more than 1 px.

## Frame-time stats

The window logs average, 50th/99th percentile, max and missed vsyncs (frames over 1.5x the target
interval) every 2 s and reports them to the daemon; they appear in `glassesctl status` under
`compositor.frame_stats`.

## Tests

- `cargo test -p glasses-compositor`: pure layers (geometry, patterns, optics, CPU reference, keys,
  client) plus GPU tests that render to a texture and compare with the CPU reference. GPU tests need a
  GPU or software adapter and **skip with a message** when none exists; set `GLASSES_REQUIRE_GPU=1` to
  make that an error.
- Headless screenshots with the same renderer: `glasses-compositor --screenshot out.png --pattern text`
  (also `--calibration`, `--offsets lx,ly,rx,ry`, `--optics file`).
