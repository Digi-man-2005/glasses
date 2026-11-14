# Troubleshooting

| Symptom | Cause / fix |
|---|---|
| `glassesctl`: cannot read API token | `glassesd` has not run yet (it creates the token), or `GLASSES_TOKEN_FILE` points elsewhere. |
| `glassesctl`: cannot connect | daemon not running or `api.port` differs; set `GLASSES_PORT`. The API only listens on 127.0.0.1. |
| API connection refused with 403 | The client sent an `Origin` header (browsers do). Use a native client. |
| `no glasses connected` | No control device found. Check `device.sim_addr` (simulator) or, on hardware, that VID/PID match the firmware. |
| `unsupported protocol version N` | Firmware and host speak different protocol versions; update the older one. |
| `cannot switch from Off to Game` | By design: OFF -> WORK -> GAME. Enter WORK first. |
| `display_warning` in status | The OS refused a display mode not advertised by the glasses' EDID. The daemon never forces custom resolutions. |
| Some console content is black | HDCP is handled by the dock and bridge hardware, not software; use an HDCP-capable dock. |
| `idf.py` says "cmake must be available" | `python $IDF_PATH/tools/idf_tools.py install cmake ninja`, then re-run `export.sh`. |
| ESP-IDF says `ruamel.yaml.clib` not found | Python 3.9 `importlib.metadata` vs newer wheel naming: `pip install ruamel.yaml.clib==0.2.12` in the IDF Python env. |
| The display went dark by itself | Burn-in idle policy (no input and no changing picture for 10 min dims, 30 min blanks in WORK): any input wakes it, `glassesctl focus on` pauses it. |
| Brightness dropped / "Warm" strip | The glasses are warm and lowered their brightness; see `docs/thermal.md`. `glassesctl thermal` shows the temperature. |
| `glassesctl focus on` says "monitor must be a number" | You are on an older build: focus mode needs 0.6 or later. |
| Screen Recording asked again after a rebuild (macOS) | Ad-hoc signed build: use a stable identity (`docs/packaging.md`). |
| `Ring pairing failed: pairing window is closed` | Hold the glasses button 5 s first (60 s window), then pair the ring. |
