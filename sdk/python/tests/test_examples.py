"""The shipped examples, run for real against the stack."""

from __future__ import annotations

import asyncio
import subprocess
import sys
from pathlib import Path

import pytest

from glasses import GlassesClient

EX = Path(__file__).resolve().parents[1] / "examples"
sys.path.insert(0, str(EX))


def run(script: str, stack, *args: str, timeout: int = 30) -> str:  # type: ignore[no-untyped-def]
    p = subprocess.run([sys.executable, str(EX / script), "--port", str(stack.port), "--token-file", str(stack.token_file), *args], capture_output=True, text=True, timeout=timeout)
    assert p.returncode == 0, f"{script} failed:\n{p.stdout}\n{p.stderr}"
    return p.stdout


async def test_toggle_mode_example(g: GlassesClient, stack) -> None:  # type: ignore[no-untyped-def]
    loop = asyncio.get_event_loop()
    out = await loop.run_in_executor(None, lambda: run("toggle_mode.py", stack))
    assert out.strip() == "work -> game"
    out = await loop.run_in_executor(None, lambda: run("toggle_mode.py", stack, "--to", "work"))
    assert out.strip() == "game -> work"
    p = await loop.run_in_executor(None, lambda: subprocess.run([sys.executable, str(EX / "toggle_mode.py"), "--port", str(stack.port), "--token-file", str(stack.token_file), "--to", "off"], capture_output=True, text=True))
    assert "work -> off" in p.stdout
    p = await loop.run_in_executor(None, lambda: subprocess.run([sys.executable, str(EX / "toggle_mode.py"), "--port", str(stack.port), "--token-file", str(stack.token_file), "--to", "game"], capture_output=True, text=True))
    assert p.returncode != 0 and "cannot switch" in (p.stderr + p.stdout)
    await g.set_mode("work")


async def test_assistant_card_example_puts_the_answer_on_screen(g: GlassesClient, stack) -> None:  # type: ignore[no-untyped-def]
    loop = asyncio.get_event_loop()
    out = await loop.run_in_executor(None, lambda: run("assistant_card.py", stack, "17 * 24"))
    assert "shown in" in out
    card = (await g.call("get_compositor_state"))["overlay"]["cards"][0]
    assert card["title"] == "17 * 24" and "408" in card["body"]
    assert card["ttl_ms"] == 15000


async def test_assistant_card_function_accepts_sync_and_async_assistants(g: GlassesClient) -> None:
    from assistant_card import show_answer, toy_assistant

    async def llm(q: str) -> str:
        await asyncio.sleep(0.01)
        return f"**{q}**: because *reasons*"

    a = await show_answer(g, "2 + 2", toy_assistant, card_id="sync")
    b = await show_answer(g, "why?", llm, card_id="async")
    bodies = {c["id"]: c["body"] for c in (await g.call("get_compositor_state"))["overlay"]["cards"]}
    assert "`4`" in bodies[a] and "reasons" in bodies[b]
    assert "only do arithmetic" in toy_assistant("tell me a story")
    assert "1 + 1" not in toy_assistant("__import__('os')")  # nothing but arithmetic is ever evaluated


async def test_market_ticker_scrolls_and_cleans_up(g: GlassesClient) -> None:
    from market_ticker import Quotes, run_ticker, window

    assert window("abcdef", 4, 4) == "efab", "wraps around"
    q = Quotes({"X": 100.0})
    q.step()
    assert q.render().startswith("X ")

    bodies = []

    async def watch() -> None:
        while True:
            cards = (await g.call("get_compositor_state"))["overlay"]["cards"]
            if cards and cards[0]["style"] == "strip":
                bodies.append(cards[0]["body"])
            await asyncio.sleep(0.05)

    w = asyncio.ensure_future(watch())
    lat = await run_ticker(g, seconds=1.5, hz=10, width=60, chars_per_second=20)
    w.cancel()
    assert 10 <= len(lat) <= 17, f"{len(lat)} updates in 1.5 s at 10 Hz"
    assert len(set(bodies)) > 5, "the strip text moves"
    assert all(len(b) == 60 for b in bodies)
    assert sorted(lat)[len(lat) // 2] < 50, "median update round trip under 50 ms"
    assert (await g.get_status())["overlay"]["cards"] == 0, "the strip is removed when the ticker stops"
