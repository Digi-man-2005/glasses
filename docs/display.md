# Display control and restore safety

WORK needs the glasses' display in side-by-side (3840x1080 at 60 Hz for a 1920x1080 panel). GAME
needs the game's refresh rate (default 90 Hz) and optionally VRR. The daemon changes the mode of
**the glasses' display only**, and always puts the original mode back.

## Which display may be touched

* Only a display that is not built-in **and** whose name matches `device.edid_name`, or whose id is
  listed in `display.allow_display_ids`.
* The built-in display and every other monitor are never changed. Tests assert this.
* Only modes the OS advertises are used: exact refresh rate, else the highest advertised rate below
  the request. Never a custom mode. VRR is used only when requested.
* `display.control = false` turns all of it off.

## Restore, in layers

1. Before the first change the daemon records the original mode in `<config>/display_restore.json`
   and starts `glassesd-guard`, a tiny separate process that waits for the "armed" handshake.
   If the guard cannot start, **nothing is changed** (for a real OS display).
2. Normal exit, `OFF`, device disconnect, SIGTERM/Ctrl-C: the daemon restores and disarms the guard.
3. Panic: a panic hook restores.
4. `abort()` or `kill -9`: the guard sees its stdin close without a "disarm" and restores.
5. macOS: changes are made with `kCGConfigureForAppOnly`, so the OS itself reverts them when the
   process dies. Windows: `CDS_FULLSCREEN`, same idea.
6. Guard killed as well: the journal remains. The next daemon start restores from it, or run
   `glassesd --restore-display` (or `glassesctl display restore`) by hand.

Restore is idempotent, retries, and treats an unplugged display as nothing to do.

## Commands

* `glassesd --list-displays` read-only: lists displays and modes, changes nothing.
* `glassesd --restore-display` applies the journal.
* `glassesctl display` shows inventory, applied/original mode, guard state and the last change.
* `glassesctl display restore` restores now.

## Testing without risking a real screen

`display.backend = "sim:<file>"` uses a simulated display set (a built-in 2940x1912@60 and a
"GLASSES" display with 60/90/120 Hz and VRR 48-120 modes), with knobs for slow, failing, or
ignoring drivers. `host/core/tests/display_restore.rs` kills real processes (normal exit, panic,
abort, SIGKILL, victim+guard) against it; `display_modes.rs` drives WORK<->GAME through the daemon.

## Limits

* >60 Hz and VRR on a real display are untested: the development machine has only a 60 Hz panel.
* Windows is compile-checked locally; CI runs the restore tests there (process liveness uses
  `OpenProcess` + `GetExitCodeProcess`). It has not been tried on a real glasses display.
