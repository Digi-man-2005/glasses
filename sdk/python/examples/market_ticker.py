"""A scrolling market ticker strip along the lower edge of the glasses.

Quotes are a synthetic random walk (no network, no real data): swap ``Quotes`` for your feed.
The strip is a single-line card (``style="strip"``) whose text window slides along the quote
string; each step is one ``update_card`` call.

    python examples/market_ticker.py --seconds 30
"""

from __future__ import annotations

import argparse
import asyncio
import random
import time
from typing import Dict, List

from glasses import GlassesClient


class Quotes:
    """A small random-walk price feed."""

    def __init__(self, symbols: Dict[str, float], seed: int = 7) -> None:
        self.prices = dict(symbols)
        self.last = dict(symbols)
        self.rng = random.Random(seed)

    def step(self) -> None:
        for s in self.prices:
            self.last[s] = self.prices[s]
            self.prices[s] = max(0.01, self.prices[s] * (1 + self.rng.gauss(0, 0.002)))

    def render(self) -> str:
        parts = []
        for s, p in self.prices.items():
            pct = (p / self.last[s] - 1) * 100
            arrow = "▲" if p >= self.last[s] else "▼"
            parts.append(f"{s} {p:,.2f} {arrow} {abs(pct):.2f}%")
        return "   │   ".join(parts) + "   │   "


def window(text: str, offset: int, width: int) -> str:
    """``width`` characters of ``text`` starting at ``offset``, wrapping around."""
    doubled = text * (1 + width // max(1, len(text)) + 1)
    o = offset % len(text)
    return doubled[o : o + width]


async def run_ticker(g: GlassesClient, *, seconds: float = 30.0, hz: float = 10.0, width: int = 100, chars_per_second: float = 12.0) -> List[float]:
    """Scroll the ticker for ``seconds``. Returns each update's round-trip time in ms."""
    quotes = Quotes({"AAPL": 191.2, "MSFT": 402.1, "NVDA": 131.5, "BTC": 67_210.0, "EUR/USD": 1.0842})
    text = quotes.render()
    card = await g.show_card("", window(text, 0, width), style="strip")
    latencies: List[float] = []
    start = time.perf_counter()
    tick = 0
    try:
        while time.perf_counter() - start < seconds:
            if tick % int(hz * 3) == 0 and tick:  # new quotes every few seconds
                quotes.step()
                text = quotes.render()
            offset = int((time.perf_counter() - start) * chars_per_second)
            t0 = time.perf_counter()
            await g.update_card(card, body=window(text, offset, width))
            latencies.append((time.perf_counter() - t0) * 1000)
            tick += 1
            await asyncio.sleep(max(0.0, 1 / hz - (time.perf_counter() - t0)))
    finally:
        await g.dismiss_card(card)
    return latencies


async def main() -> None:
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("--port", type=int, default=47810)
    ap.add_argument("--token-file")
    ap.add_argument("--seconds", type=float, default=30.0)
    ap.add_argument("--hz", type=float, default=10.0)
    args = ap.parse_args()
    async with GlassesClient(port=args.port, token_file=args.token_file) as g:
        lat = await run_ticker(g, seconds=args.seconds, hz=args.hz)
    lat.sort()
    print(f"{len(lat)} updates; round trip p50 {lat[len(lat) // 2]:.1f} ms, max {lat[-1]:.1f} ms")


if __name__ == "__main__":
    try:
        asyncio.run(main())
    except KeyboardInterrupt:
        pass
