# glassesctl reference

`glassesctl <command>`. It talks to `glassesd` over the local API (127.0.0.1 only, token file; see `docs/setup.md`).
`--version` prints the version. Everything is also available as a JSON-RPC method (`protocol/api.md`); `glassesctl raw <method> [json]` calls any method.

| Command | What it does |
|---|---|
| `status` | full status: mode, device, video, display, thermal, burn-in, ring, capture, anchor latency |
| `mode off\|work\|game` | switch mode (OFF to WORK to GAME) |
| `dim <0-100>` / `brightness <0-100>` | dimming (to the darkest the glasses can be) / panel brightness |
| `video auto\|2d\|sbs [--force]` | video format |
| `anchor on\|off` | 3DoF anchor in GAME (needs a borderless-windowed game; refused while the glasses are hot) |
| `recentre` | make the current gaze the anchor's forward |
| `layout single\|two\|three\|next\|previous` | WORK layout |
| `source <monitor> <spec>` | what a virtual monitor shows (`display:N`, `window:...`, `none`); `sources` lists what can be captured |
| `scale fit\|1:1 [monitor]`, `pan <monitor> <dx> <dy>`, `focus <monitor>` | per-monitor scaling, panning, which monitor has focus |
| `card ...`, `notify <text>`, `clear` | overlay cards, toasts, clear |
| `focus on\|off\|toggle` | **focus mode**: pause idle dim/blank (the pixel orbit keeps running) |
| `burn-in` | live burn-in state: orbit, idle state, share of dimmed blocks |
| `thermal` | temperature, level, caps, last 10 minutes |
| `ring` | ring link state, battery, name |
| `ring pair` / `ring stop` / `ring forget` | open (60 s) / close the pairing window; forget the bonded ring |
| `ring map [<kind> <action>]` | show / set the standalone ring mapping (kinds: tap double_tap long_press swipe_next swipe_prev long_release press_down press_up; actions: none cycle_dimming toggle_video brightness_up brightness_down sleep_wake) |
| `ring learn button\|swipe_up\|swipe_down\|cancel`, `ring hid [clear]` | HID remote learn mode and its table |
| `display`, `display restore` | display inventory and the display-restore safety state; put the glasses' display back now |
| `pattern <name>`, `offset ...`, `calibrate` | test patterns and per-eye alignment |
| `watch` | stream events |
