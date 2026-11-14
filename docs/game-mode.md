# GAME mode (design proposal, needs approval before code)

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

## Proposed: 3DoF anchor (opt-in)
Show the game as a virtual screen fixed in the room; head rotation moves your view over it.
1. Capture the chosen game display with the existing M3 capture backend (privacy rules unchanged:
   chosen source only, in memory, visible CAPTURING indicator).
2. Render the frame as a textured quad at distance with a configured width in degrees, rotated by the
   inverse of the latest orientation quaternion, per eye with the existing optics/disparity path.
3. Late latching: sample the newest orientation immediately before the draw, and extrapolate by the
   time to the next vsync using the angular rate (clamped, so noise cannot throw the picture).
4. Recentre resets yaw (already in the pipeline).

## Latency measurement
Each IMU sample carries the device timestamp. We log motion-to-photon for the software part:
`orientation received -> frame submitted` and `-> presented` (p50/p95/max, exposed in `get_status`).
Budget: under 8 ms for the part we control. Display scan-out and the sensor's own latency are
hardware and are NOT included (needs real glasses).

## Tests
* Pure math (quaternion -> view matrix, extrapolation, clamping) as unit tests.
* Offscreen GPU tests: a known orientation moves a test pattern by the expected number of pixels.
* Latency test with the simulator's IMU stream and the fake capture backend.

## Not testable here
Real IMU axes/mounting, real capture of a game at 90/120 Hz, true motion-to-photon, VRR.

## Decisions needed
1. Approve this design (or change it).
2. Is the 0 ms bypass default plus opt-in anchor the right split?
