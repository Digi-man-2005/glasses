"""Switch the glasses between WORK and GAME from a script.

    python examples/toggle_mode.py              # toggle WORK <-> GAME (OFF -> WORK)
    python examples/toggle_mode.py --to game
    python examples/toggle_mode.py --to off
"""

from __future__ import annotations

import argparse
import asyncio

from glasses import GlassesClient, GlassesError


async def main() -> None:
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("--to", choices=["work", "game", "off", "toggle"], default="toggle")
    ap.add_argument("--port", type=int, default=47810)
    ap.add_argument("--token-file")
    args = ap.parse_args()
    async with GlassesClient(port=args.port, token_file=args.token_file) as g:
        before = (await g.get_status())["mode"]
        try:
            after = await g.toggle_work_game() if args.to == "toggle" else await g.set_mode(args.to)
        except GlassesError as e:
            raise SystemExit(f"cannot switch: {e.message}")
        print(f"{before} -> {after}")


if __name__ == "__main__":
    asyncio.run(main())
