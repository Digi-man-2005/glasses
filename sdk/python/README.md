# glasses-sdk (Python)

Async client for the `glassesd` local API: assistant cards, ticker strips, toasts, WORK layouts and
sources, modes, patterns, alignment. It only ever talks to `127.0.0.1`.

```sh
pip install -e "sdk/python[dev]"       # Python 3.10+, depends on `websockets`
```

```python
import asyncio
from glasses import GlassesClient

async def main():
    async with GlassesClient() as g:                      # token from glassesd's per-user token file
        await g.set_work_layout("two")
        await g.set_source(0, "window:Terminal")            # nothing is captured until you assign a source
        card = await g.show_card("Build finished", "All **93 tests** pass.\n\n- `cargo test` ok", ttl_ms=8000)
        async for ev in g.events():                         # ring_event, card_dismissed, mode_changed, ...
            if ev["name"] == "card_dismissed" and ev["params"]["id"] == card:
                break

asyncio.run(main())
```

- Connection: `GlassesClient(port=47810, token=None, token_file=None, timeout=5.0)`. The token file defaults to
  `$GLASSES_TOKEN_FILE`, else the per-user glasses config directory (`token`).
- Errors: `GlassesError(code, message)` for anything the daemon refuses (`-32601` unknown method, `-32602`
  bad parameters, `-32001` no glasses connected), `AuthError` for a refused token, `ConnectionFailed` when the
  daemon is not reachable or the connection drops.
- Any API method is available as `await g.call("method", **params)`; typed helpers cover the common ones. See
  [`protocol/api.md`](../../protocol/api.md) for every method and notification.

## Examples

| file | what it does |
|---|---|
| `examples/assistant_card.py` | runs a function (your assistant) and shows its markdown answer as a card |
| `examples/market_ticker.py` | scrolling ticker strip along the lower edge (synthetic quotes) |
| `examples/toggle_mode.py` | toggles WORK <-> GAME, or sets a mode |

## Tests

The tests start a real `glasses-sim` and `glassesd` (no mocks of the API):

```sh
cargo build -p glassesd -p glasses-sim            # (add --no-default-features to glassesd on Linux)
pytest sdk/python                                  # GLASSES_BIN_DIR overrides target/debug
```
