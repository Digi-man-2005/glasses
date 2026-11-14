# WORK mode (M3): capture, virtual monitors, overlay, SDK

Your real desktop as sharp, head-locked virtual monitors with assistant cards on top.
The compositor (`glasses-compositor`) does the capture and drawing; `glassesd` owns the layout and
the overlay state; the Python SDK and `glassesctl` drive it.

![three monitors with cards](images/work-three-monitors-cards.png)

*Headless render from synthetic sources (no real desktop): three monitors, the capture indicator
(top-left), markdown cards, a toast and a ticker strip.*

## Privacy rules (enforced in one tested place)

- **Only sources you choose are captured.** A monitor with no source (`none`, the default) captures nothing and
  does not even ask the OS about permission.
- **Never the glasses' own display, never the compositor's own windows** (that would be a feedback loop).
  macOS excludes our windows in the capture filter; Windows marks our window with
  `SetWindowDisplayAffinity(WDA_EXCLUDEFROMCAPTURE)`. A full-screen compositor excludes the display it draws on.
  The source list shows excluded sources with the reason.
- **Frames stay in memory.** Nothing in `capture/` touches the filesystem; a test greps the code for it.
  (`--screenshot` renders synthetic sources only.)
- **A visible indicator**: a red `CAPTURING display:0 window:...` badge is always in the overlay while any
  stream is live (it only dims with the idle burn-in protection, it never disappears).

## Sources and layouts

```sh
glassesctl layout single|two|three|next      # presets, all inside the central ~35 degrees
glassesctl source 0 display:0                 # none | display:N | window:TEXT (title or app, case-insensitive)
glassesctl source 1 "window:Terminal"
glassesctl scale 1:1  [monitor]               # 1:1 pixel mapping, or `fit` (Lanczos-3 resampling)
glassesctl pan 0 40 0                         # move a 1:1 crop
glassesctl focus 1                            # also: ring swipes
glassesctl sources                            # what can be captured, what is, permission, latency
```

- Presets: `single` (one centre monitor, 30 degrees), `two` (two side by side, 17 degrees each), `three` (large
  centre 17 degrees + two 8.5 degree sides). Switching a preset keeps what each monitor shows.
- Assignments, scale mode and pan are saved in `work_layout.json` in the config directory (defaults from `[work]` in
  `glassesd.toml`).
- Keyboard in the window: `L` next layout, `[` `]` focus, `Z` 1:1/fit, arrows pan (shift = faster).
- Ring: swipes move focus between monitors; a **tap with no card to dismiss** steps to the next layout preset
  (`[work] tap_cycles_layout = false` turns that off).

### Text sharpness

`fit` resamples with a Lanczos-3 filter (two separable passes, kernel widened when downscaling so thin text does not
alias). `1:1` copies source pixels to panel pixels with integer coordinates and no filtering at all, so text is exactly
as crisp as the source. A source bigger than the monitor is cropped (pan to move); a window source is usually small
enough to show whole. The cursor is part of the captured frame.

![1:1 window](images/work-one-to-one-window.png)

### Panel field of view

Layouts are in degrees; pixel positions come from the panel's horizontal FOV with a rectilinear projection. The values
are **derived design targets, not measured lens data**:

```toml
[display]
preset = "production"        # 38.7 deg horizontal: from the 45 deg diagonal target at 1920x1200 (16:10)
# preset = "seeya_prototype" # 36 deg horizontal: from the 41 deg diagonal prototype optic at 1920x1080 (16:9)
# fov_h_deg = 40.0           # or give the horizontal FOV ...
# fov_diag_deg = 45.0        # ... or the diagonal; converted with the panel aspect ratio
```

`get_status` reports the value in use and where it came from. Replace with the optical designer's measured number.
`glasses-compositor --fov-h / --fov-diag / --fov-preset` override it for experiments.

## Overlay

Assistant cards (title, markdown body: **bold**, *italic*, `code`, lists, code blocks; optional PNG/JPEG image; time to
live), single-line **strips** (tickers) along the lower edge, toasts, the capture indicator and permission notices are
rasterised at 1:1 into an alpha layer and composited on the GPU with:

- **disparity**: left eye shifted +, right eye -, so the overlay floats slightly in front of the monitors
  (`overlay_disparity_px`, default 2);
- **burn-in protection**: the static overlay orbits by up to 2 px, one step every 90 s, and dims to 45 % after 60 s
  without a change (monitors are not dimmed); any change brings it back to full brightness.

Card updates: the daemon pushes the new overlay to the compositor in well under a millisecond; in the real window
the update is on the frame handed to the display about one vsync later (see Latency).

## Missing permission

macOS needs Screen Recording permission for the app that started the compositor. Without it the compositor
captures nothing, shows an on-screen notice with the steps, and `glassesctl sources` reports
`permission: denied` with the same text:

![permission notice](images/work-permission-notice.png)

*Simulated state, headless render with the macOS wording.* It never prompts on its own:
`glasses-compositor --request-permission` asks the OS (shows the system prompt), and
`--open-permission-settings` opens the settings page. Enabling the permission only reaches apps started
afterwards: restart the terminal/IDE that launches the compositor.

## Latency

Reported in `glassesctl sources` (`latency`) and logged every 2 s: `capture_to_present_ms` is the time from a captured
frame arriving in the compositor to the moment it is handed to the display, and `card_update_ms` for overlay updates.
It **excludes** OS compositing and the panel's scan-out, so it is a lower bound on glass-to-glass latency.

## Platforms

| | capture | status |
|---|---|---|
| macOS | ScreenCaptureKit (`screencapturekit` crate, macOS 14+) | run on this machine: display and window sources, 1:1, permission flow |
| Windows | Windows Graphics Capture (`windows-capture` crate) | **compiles in CI, never run on a Windows machine** |
| Linux | none yet (M6); `--fake-capture` for the layout | stub with a clear error |

`--fake-capture` (any platform) uses synthetic displays and windows, for demos and tests.
