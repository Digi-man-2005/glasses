# Glasses user guide

## What you have

One pair of glasses, two ways to use them:

* **HOSTED** (Mac, Windows PC, later Linux): plug the glasses into the computer. **WORK** shows sharp, head-locked virtual
  monitors (a capture of the displays and windows you choose) plus assistant cards; **GAME** gets out of the way so a game runs at
  full speed. The optional **3DoF anchor** makes the game a room-fixed screen.
* **STANDALONE**: plug the glasses into a console through an HDMI-to-USB-C dock. No software; the ring and the button change
  brightness, dimming, 2D/side-by-side and sleep. It is usable within 3 seconds of power and remembers your dimming.

## Install

* **macOS:** open `Glasses-<version>.dmg`, drag Glasses to Applications. Run `Glasses.app/Contents/Resources/agent/install-agent.sh` once
  so the daemon starts at login. The first run asks for **Screen Recording** permission (the glasses can only show what you allow).
  A build from a developer machine is not notarized: right-click > Open the first time.
* **Windows:** run `Glasses-Setup-<version>.exe` (no administrator needed). SmartScreen may warn because the installer is not signed yet: More info > Run anyway.
* **Linux:** see `docs/linux.md`.

## First run

1. Plug the glasses in. `glassesctl status` should say `connected: true`.
2. `glassesctl mode work`, then start `Glasses` (the compositor). Choose what a virtual monitor shows: `glassesctl source 0 display:1`.
3. Add monitors with `glassesctl layout two`; pick 1:1 for text with `glassesctl scale 1:1`.
4. Align the eyes once with `glassesctl calibrate` (arrow keys or the ring) and save.

## Games and the anchor

`glassesctl mode game`: the glasses show the game's signal directly, with nothing added. For the room-fixed screen run the game in
**borderless windowed** mode (exclusive full screen cannot be captured), pick its display or window as the source, then `glassesctl anchor on`.
You will be told how much input lag the anchor adds (about one capture, roughly 20 ms; "estimated" until measured). Normal GAME mode is unaffected.

## The ring and the button

Pair the ring: hold the glasses button 5 s (a 60 s window opens), hold the ring button 5 s. "Ring paired: <name>" confirms it.
Forget it: hold the glasses button 10 s or `glassesctl ring forget`. Press, double press, long press, swipe up/down do what `glassesctl ring map`
shows; change them with `glassesctl ring map <kind> <action>`. Any standard Bluetooth remote works too: `glassesctl ring learn button`, then press its key.

## Keeping the display healthy

* **Burn-in:** the picture drifts by a few pixels, long-static regions fade a little, and an idle display dims and then blanks (WORK: 10 and 30
  minutes, only when you neither touch anything nor anything changes). `glassesctl focus on` pauses the idle dimming while you watch charts. A small
  half-disc in the corner shows when dimming is active. See `docs/burn-in.md`.
* **Heat:** if the glasses get warm they lower brightness themselves and the host caps refresh; very hot and the display switches off until
  it has cooled. See `docs/thermal.md`.
* **Display modes:** the daemon changes only the glasses' own display, always puts it back, and never touches your other screens. See `docs/display.md`.

## Privacy

The compositor captures only the sources you choose, never the glasses' own display or its own windows; frames stay in memory, nothing is saved or
sent, and a red **CAPTURING** badge is visible whenever capture is on (even when the picture is blank).

## When something is wrong

`docs/troubleshooting.md`. Useful first commands: `glassesctl status`, `glassesctl thermal`, `glassesctl display`, `glassesctl ring`.
