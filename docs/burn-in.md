# Burn-in protection (micro-OLED)

Static content (menu bars, window frames, text columns, bright pages) can leave a permanent ghost on an OLED.
The glasses protect the **virtual monitors** (not only the overlay) in three layers. All of it is configurable
per mode, and WORK is gentler than GAME so a trading desk is not disrupted.

1. **Whole-frame pixel orbit.** The picture drifts through a 3 px orbit, one step every 90 s, the same in both
   eyes (stereo alignment is untouched). In 1:1 mode the shift is whole pixels, so text stays bit-exact; a few
   pixels of black appear at one edge. The orbit never pauses, not even in focus mode.
2. **Static-region dimming.** The picture is divided into 32x18 blocks. A block that has not changed for 10 minutes
   fades to the midpoint, after 30 minutes to the floor (WORK 75 %, GAME 60 %, never below 40 %). Any change in a block
   brings it back within a couple of seconds; the dim map is smoothed so no block edges show.
3. **Idle policy.** *Idle* means **no input and no meaningful content change** (more than 2 % of the picture changing
   in a second; a ticking clock does not count, video and games do). Then the display dims to 40 % (WORK after
   10 min, GAME after 5 min) and goes black (WORK after 30 min, GAME after 15 min). Any input (ring, button, keyboard,
   an API call) or content change wakes it at once. While blank, the red CAPTURING indicator stays: capture continues.

A small half-filled disc in the top-right corner shows whenever any dimming is active.

## Focus mode

`glassesctl focus on|off|toggle` (API `set_focus_mode`, `toggle_focus_mode`) pauses the idle dim and blank, for
reading or watching charts without touching anything. The orbit and static dimming keep running. You can put it on a ring
gesture: `[input.work] long_press = "toggle_focus_mode"` (or any other gesture/mode).

## Configuration

`[burn_in.work]` and `[burn_in.game]` in `glassesd.toml` (see `glassesd.example.toml`): `enabled`, `orbit_radius_px`,
`orbit_step_s`, `static_dim`, `static_after_s`, `static_floor`, `idle_dim_after_s`, `idle_dim_to`, `idle_blank_after_s`,
`fade_s`, `content_fraction`. The compositor flag `--no-burn-in` turns all of it off for lab work. Calibration and the
test patterns are never touched. `glassesctl burn-in` shows the live state (orbit position, idle state, share of dimmed blocks).

## Honest limits

The right numbers depend on how this particular micro-OLED ages, which nobody has measured: the defaults are conservative
guesses meant to be tuned. The effect of dimming on text legibility at 75 % is judged by eye, not measured.
