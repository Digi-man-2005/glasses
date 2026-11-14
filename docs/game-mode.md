# GAME mode

## For players (read this first)
* **Normal GAME mode needs nothing from your game.** The glasses show the game's signal directly,
  with 0 ms added. Exclusive full-screen is fine there.
* **The optional 3DoF anchor (room-fixed virtual screen) needs the game in *borderless windowed*
  mode** (some games call it "windowed fullscreen"), because the anchor works by capturing the game's
  window or display. **Exclusive full-screen games cannot be anchored**: the capture is blank or
  refused. Switch the game to borderless windowed, then `glassesctl source 0 display:N` (or the
  window) and `glassesctl anchor on`.
* Turning the anchor on shows "Anchor adds ~N ms input lag"; with "(estimated)" until a real
  measurement exists. Turn it off to get the 0 ms path back.
* The head-tracking budget (< 8 ms) depends on the glasses streaming orientation at 200 Hz or
  faster. The firmware streams at 400 Hz by default and never below 200 Hz. The BNO086's game
  rotation vector is specified up to 400 Hz; confirm the real rate in `docs/bringup.md`.

# Design and measurements

## What exists
* WORK<->GAME switching: bypass/passthrough renderer, refresh (default 90 Hz, optional VRR),
  dimming 800, video format auto. Display mode changes go through the safe display manager
  (`docs/display.md`).
* IMU pipeline in the daemon: sensor-to-display mount, One-Euro smoothing, yaw recentre, slow drift
  correction while still. Orientation is forwarded to the compositor only while the anchor is on.
* The compositor currently ignores `Orientation` (`app.rs`).

## Default GAME path: no added latency
The glasses show the game's signal directly (hardware bypass). The compositor does nothing in the
frame path, so GAME adds 0 ms. The anchor is opt-in (`glassesctl anchor on`).

## 3DoF anchor (opt-in; approved in principle)
Show the game as a virtual screen fixed in the room; head rotation moves your view over it.

### Two different latencies (stated and measured separately)
| | What it is | Budget / expectation | Where measured |
|---|---|---|---|
| **Head-motion latency** | newest orientation sample (arrival at the daemon) -> the frame using it is handed to the display | **< 8 ms** (software part only) | compositor, logged p50/p95/max, in `get_status.anchor` |
| **Content latency** | game pixel on the captured source -> shown on the glasses | **~20 ms** added to the game itself (M3 measured 20-22 ms in a debug build, one vsync + capture) | existing capture-to-present stats, in `get_status.anchor` |

The anchor therefore **adds roughly one capture's worth of input lag to the game**, even though the
head-tracked view itself stays responsive (the reprojection runs every vsync on the newest
orientation, independent of how old the captured frame is). Turning the anchor on shows a toast:
"Anchor adds ~N ms input lag" where N is the measured content latency (20 until a measurement exists).
The default bypass path does not have this lag. Display scan-out and the sensor's own latency are
hardware and are not in either number (needs real glasses).

### Where the game renders when anchored
The compositor can only reproject what it can capture, and the glasses' display is the one it draws
on (never captured). So the game must draw somewhere else, and the compositor captures that.
* **Game on another display** (the Mac's built-in screen, or any other monitor): works on macOS
  (ScreenCaptureKit) and Windows (Windows Graphics Capture). This is the primary design and what
  you have today: the built-in display is the game's screen, the glasses show the anchored view.
* **Game window on the glasses' display, underneath our window:** window capture works on both OSes
  even when the window is covered, so with the glasses as the only display the game runs
  windowed/borderless and the compositor captures that window by id (a chosen source, as always).
* **Not possible / not promised:**
  * a virtual display created by us: macOS only has private API for it (CGVirtualDisplay), Windows
    needs a signed indirect-display driver; we ship neither;
  * exclusive-fullscreen games on Windows, and anything with DRM, protected content or anti-cheat
    that blocks capture (the capture comes back black);
  * zero-copy sharing with the game: it is a capture, so the ~20 ms above is the floor.
  If the chosen source cannot be captured, the anchor shows a clear notice and keeps the bypass path.

### Last-moment orientation and prediction
* The compositor receives orientation on a dedicated stream (not the general event queue) and keeps only
  the newest sample in a shared cell written by the network thread.
* The sample is read **immediately before the draw is built and submitted**, not when the frame
  started, so frame-start jitter does not become head-motion latency.
* **Short prediction:** rotate the sample forward by the angular velocity (from the last two samples)
  times the time until scan-out: time to the next vsync plus a configured display scan-out allowance
  (compositor flag `--anchor-scanout-ms`, default 4 ms, a guess to tune on real glasses). Capped at 16 ms and at 5
  degrees total, and skipped if the sample is older than 30 ms, so noise cannot throw the picture.
  Prediction is on by default and `--anchor-no-predict` turns it off for A/B comparison.
* Reprojection itself is a per-pixel ray -> plane intersection (handles yaw, pitch and roll, and
  perspective); both eyes use the same orientation (the virtual screen is far, no disparity).

### Plan
1. Daemon: orientation stream with arrival timestamps, anchor latency in `get_status`, the notice.
2. Compositor: `anchor` module (pure math, prediction, stats), GPU reprojection pass, last-moment
   sampling, latency reporting.
3. Overlay (cards, the CAPTURING indicator) stays head-locked on top of the anchored screen.

## Measured (this Mac, release build, simulator IMU at 200 Hz, fake capture; hardware excluded)
| | p50 | p95 | max |
|---|---|---|---|
| head-motion (daemon receives sample -> frame handed to display) | 3.7 ms | 6.2 ms | 7.2 ms (budget < 8 ms: met) |
| of which daemon -> compositor hop | 0.07 ms | 0.12 ms | 0.2 ms |
| sample spacing at 200 Hz | 4.7 ms | 5.9 ms | 6.0 ms |
| content (captured frame in compositor -> handed to display) | 13.5 ms | - | 32 ms |

Head-motion latency is dominated by waiting for the next sample: with a 100 Hz-effective sensor
the same pipeline measured p95 10.2 ms (over budget), so **the 8 ms budget needs a sensor stream of
about 200 Hz or faster and evenly spaced**. The pipeline itself adds under 1 ms. Content latency
excludes the OS's own capture delivery, so the real figure is higher than the compositor measures;
the "~N ms" notice uses the compositor figure (20 ms until measured). Real sensor rate, capture of
a real game and panel scan-out are NOT measured here.

How to try it: `glassesctl source 0 display:N` (the display or window the game is on),
`glassesctl mode game`, `glassesctl anchor on`, `glassesctl status` (see `anchor_latency`).

## Tests
* Pure math: quaternion -> rotation, prediction, clamping, stale-sample rule.
* Offscreen GPU: identity orientation equals the unanchored picture; a known yaw moves a test
  pattern by the exact expected pixels; roll rotates it; outside the screen is black; indicator
  still drawn.
* Daemon/compositor: orientation stream from the simulator's IMU; anchor on/off; notice shown.
* Latency: head-motion and content latency measured end to end with the simulator and fake capture.

## Not testable here
Real IMU axes/mounting, real capture of a game at 90/120 Hz, true motion-to-photon, VRR, the
scan-out allowance value.
