# glassesd local API (JSON-RPC 2.0 over WebSocket)

`ws://127.0.0.1:<port>/?token=<token>` (default port 47810; or `Authorization: Bearer <token>`).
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
| `show_card`, `update_card`, `dismiss_card`, `notify`, `clear_overlay`, `set_work_layout` | see source `rpc.rs` | overlay (rendered from M3) |
| `recentre`, `set_anchor` | - / `enabled` | GAME 3DoF anchor (M4) |
| `inject_input` | `kind`: tap, double_tap, long_press, swipe_next, swipe_prev | for external ring stacks |
| `start_calibration`, `calibration_nudge` (`eye`,`dx`,`dy`), `calibration_control` (`action`: switch_eye/toggle_axis), `finish_calibration` (`save`) | | calibration session |
| `get_compositor_state` | - | snapshot for a (re)connecting compositor |
| `report_frame_stats` | frames, avg_ms, p50_ms, p99_ms, max_ms, missed, fps, target_hz, window | sent by the compositor |

## Notifications (no `id`)

`mode_changed`, `ring_event`, `video_format_changed`, `video_mismatch`, `video_mismatch_cleared`,
`device_connected`, `device_disconnected`, `thermal_warning`, `card_dismissed`, `assistant_summoned`,
`fault`, and `compositor` (params = one compositor command: `renderer`, `offsets`, `overlay`, `layout`,
`recentre`, `focus_monitor`, `calibration`, `output_sbs`, `pattern`).
