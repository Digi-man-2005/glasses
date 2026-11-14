# glassesd local API (JSON-RPC 2.0 over WebSocket)

`ws://127.0.0.1:<port>/` with the header `Authorization: Bearer <token>` (default port 47810). **The token is never accepted in the URL**
(a request that puts it there is refused with 400, even if the header is right).
Loopback only. The token is in `<config dir>/token` (mode 0600). Connections that send an `Origin`
header (browsers) are refused. Messages are capped at 4 MiB. Requests are `{"jsonrpc":"2.0","id":n,
"method":..., "params":{...}}`; unknown params are errors. Errors: -32601 unknown method, -32602 bad
params, -32001 no glasses connected, -32000 other.

## Methods

| method | params | result / notes |
|---|---|---|
| `get_status` | - | mode, device, video (detected/setting/output_sbs/mismatch), refresh, thermal, pattern, calibration, overlay counts, `compositor.frame_stats` |
| `set_mode` | `mode`: off/work/game | OFF->WORK, WORK<->GAME, any->OFF only |
| `revert_mode` | - | undo the last switch |
| `set_dimming`, `set_brightness` | `permille` 0-1000 | `applied_permille` |
| `set_video_format` | `format`: auto/two_d/sbs, `force`? | refused if it contradicts the detected source unless `force` |
| `set_pattern` | `name`: crosshair, vertical, colorbars, text, checker, black, pacing, off | needs the compositor in the video path |
| `set_eye_offsets` | `left_x,left_y,right_x,right_y`, `save`? (default true) | applied live; saved to device and host with `save` |
| `show_card` | `title`, `body`?, `image_b64`? (PNG/JPEG), `ttl_ms`?, `id`?, `style`? (`card` \| `strip`) | markdown body; an existing `id` is replaced in place; returns `{id}` |
| `update_card` | `id`, `title`?, `body`?, `image_b64`?, `ttl_ms`? | |
| `dismiss_card`, `notify` (`text`, `ttl_ms`?), `clear_overlay` | | |
| `set_work_layout` | one of `preset` (`single`\|`two`\|`three`), `count`, `monitors` (full list); `overlay_disparity_px`? | validated to the central 35 degrees; keeps sources on a preset change; saved |
| `next_layout`, `previous_layout` | - | cycle the presets |
| `set_source` | `monitor`, `source` (`none` \| `display:N` \| `window:TEXT`) | nothing is captured for `none` |
| `set_scale_mode` | `mode` (`fit` \| `one_to_one`), `monitor`? | all monitors if omitted |
| `pan_monitor` | `monitor`, `dx`, `dy` | moves a 1:1 crop (clamped by the compositor) |
| `set_focus` | `monitor` | |
| `report_capture` | the compositor's capture report | shown as `get_status.capture` (with `age_ms`) |
| `recentre`, `set_anchor` | - / `enabled` | GAME 3DoF anchor (M4) |
| `inject_input` | `kind`: tap, double_tap, long_press, swipe_next, swipe_prev | for external ring stacks |
| `start_calibration`, `calibration_nudge` (`eye`,`dx`,`dy`), `calibration_control` (`action`: switch_eye/toggle_axis), `finish_calibration` (`save`) | | calibration session |
| `get_compositor_state` | - | snapshot for a (re)connecting compositor |
| `report_frame_stats` | frames, avg_ms, p50_ms, p99_ms, max_ms, missed, fps, target_hz, window | sent by the compositor |

## Notifications (no `id`)

`mode_changed`, `ring_event`, `video_format_changed`, `video_mismatch`, `video_mismatch_cleared`,
`layout_changed`, `device_connected`, `device_disconnected`, `thermal_warning`, `card_dismissed`, `assistant_summoned`,
`fault`, and `compositor` (params = one compositor command: `renderer`, `offsets`, `overlay`, `layout`,
`recentre`, `focus_monitor`, `calibration`, `output_sbs`, `pattern`, `fov`).

`get_compositor_state` also returns `layout`, `focus`, `fov_h_deg`, `fov_source` and the overlay.
