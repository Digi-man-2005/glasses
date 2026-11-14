"""The SDK against a real glassesd + simulator."""

from __future__ import annotations

import asyncio
import base64
import statistics
import time
from pathlib import Path

import pytest

from glasses import AuthError, ConnectionFailed, GlassesClient, GlassesError

# a 2x2 red PNG
PNG = base64.b64decode("iVBORw0KGgoAAAANSUhEUgAAAAIAAAACCAYAAABytg0kAAAAEklEQVR4nGP4z8Dwn4EBCP4DAA8BAgG0EQz2AAAAAElFTkSuQmCC")


async def test_status_shows_the_simulated_glasses_in_work_mode(g: GlassesClient) -> None:
    st = await g.get_status()
    assert st["connected"] is True
    assert st["mode"] == "work"
    assert st["device"]["panel"] == "SIM"


async def test_card_lifecycle_show_update_replace_dismiss(g: GlassesClient) -> None:
    cid = await g.show_card("Answer", "The result is **42**.", ttl_ms=60_000)
    assert (await g.get_status())["overlay"]["cards"] == 1
    await g.update_card(cid, body="Now **43**.")
    state = await g.call("get_compositor_state")
    assert state["overlay"]["cards"][0]["body"] == "Now **43**."
    # same id replaces in place instead of stacking
    await g.show_card("Answer v2", "replaced", id=cid)
    state = await g.call("get_compositor_state")
    assert [c["title"] for c in state["overlay"]["cards"]] == ["Answer v2"]
    await g.dismiss_card(cid)
    assert (await g.get_status())["overlay"]["cards"] == 0


async def test_card_with_an_image_and_a_strip_and_a_toast(g: GlassesClient, tmp_path: Path) -> None:
    img = tmp_path / "x.png"
    img.write_bytes(PNG)
    a = await g.show_card("From bytes", "body", image=PNG)
    b = await g.show_card("From a path", "body", image=img)
    c = await g.show_card("", "AAPL 191.20 ▲", style="strip")
    t = await g.notify("Copied", ttl_ms=5000)
    state = await g.call("get_compositor_state")
    styles = {card["id"]: card["style"] for card in state["overlay"]["cards"]}
    assert styles[a] == "card" and styles[c] == "strip"
    assert state["overlay"]["cards"][0]["image_b64"]
    assert [x["id"] for x in state["overlay"]["toasts"]] == [t]
    assert b in styles
    await g.clear_overlay()
    assert (await g.get_status())["overlay"] == {"cards": 0, "toasts": 0}


async def test_oversized_and_bad_cards_are_rejected_with_a_reason(g: GlassesClient) -> None:
    with pytest.raises(GlassesError) as e:
        await g.show_card("t" * 500, "x")
    assert e.value.code == -32602 and "title" in e.value.message
    with pytest.raises(GlassesError):
        await g.show_card("t", "b" * 5000)


async def test_layout_presets_sources_scale_pan_and_focus(g: GlassesClient) -> None:
    lay = await g.set_work_layout("three")
    assert [m["width_deg"] for m in lay["monitors"]] == [8.5, 17.0, 8.5]
    lay = await g.set_source(1, "window:Terminal")
    assert lay["monitors"][1]["source"] == "window:Terminal"
    assert (await g.set_work_layout("two"))["monitors"][1]["source"] == "window:Terminal", "sources survive a preset switch"
    lay = await g.set_scale_mode("one_to_one", monitor=0)
    assert lay["monitors"][0]["scale"] == "one_to_one" and lay["monitors"][1]["scale"] == "fit"
    await g.pan_monitor(0, 30, -10)
    await g.pan_monitor(0, 5, 0)
    st = await g.get_status()
    assert (st["work"]["layout"]["monitors"][0]["pan_x"], st["work"]["layout"]["monitors"][0]["pan_y"]) == (35, -10)
    await g.set_focus(1)
    assert (await g.get_status())["work"]["focus"] == 1
    assert await g.next_layout() == "three"
    with pytest.raises(GlassesError):
        await g.set_focus(9)
    with pytest.raises(GlassesError):
        await g.set_source(0, "screen:1")
    # a fresh layout captures nothing until a source is assigned
    await g.set_work_layout("single")
    await g.set_source(0, "none")


async def test_mode_switching_and_the_toggle_helper(g: GlassesClient) -> None:
    assert await g.toggle_work_game() == "game"
    assert await g.toggle_work_game() == "work"
    assert await g.set_mode("off") == "off"
    with pytest.raises(GlassesError) as e:
        await g.set_mode("game")  # OFF -> GAME is not allowed
    assert "Off to Game" in e.value.message
    assert await g.toggle_work_game() == "work"  # OFF -> WORK


async def test_errors_are_typed(g: GlassesClient, stack) -> None:  # type: ignore[no-untyped-def]
    with pytest.raises(GlassesError) as e:
        await g.call("no_such_method")
    assert e.value.code == -32601
    with pytest.raises(GlassesError) as e:
        await g.call("set_dimming", permille="x")
    assert e.value.code == -32602
    with pytest.raises(AuthError):
        await GlassesClient(port=stack.port, token="wrong" * 10).connect()
    with pytest.raises(ConnectionFailed):
        await GlassesClient(port=1, token="x" * 40, timeout=1).connect()
    with pytest.raises(ConnectionFailed) as e2:
        await GlassesClient(port=stack.port, token_file="/nonexistent/token").connect()
    assert "is glassesd running" in str(e2.value)


async def test_events_stream_and_callbacks(g: GlassesClient) -> None:
    seen = []
    g.on("layout_changed", lambda p: seen.append(p))

    async def first_event(name: str) -> dict:
        async for ev in g.events():
            if ev["name"] == name:
                return ev["params"]
        raise AssertionError("stream ended")

    waiter = asyncio.ensure_future(first_event("layout_changed"))
    await asyncio.sleep(0.05)
    await g.set_work_layout("two")
    params = await asyncio.wait_for(waiter, 3)
    assert params["preset"] == "two" and params["monitors"] == 2
    await asyncio.sleep(0.05)
    assert seen and seen[-1]["preset"] == "two"
    # the ring (injected here) shows up as a ring_event with the action the daemon chose
    waiter = asyncio.ensure_future(first_event("ring_event"))
    await asyncio.sleep(0.05)
    await g.inject_input("long_press")
    assert (await asyncio.wait_for(waiter, 3))["action"] == "summon_assistant"


async def test_many_concurrent_calls_all_get_their_own_answer(g: GlassesClient) -> None:
    ids = await asyncio.gather(*(g.show_card(f"card {i}", "x", id=f"c{i}") for i in range(8)))
    assert ids == [f"c{i}" for i in range(8)], "each concurrent call got its own reply"
    results = await asyncio.gather(*(g.get_status() for _ in range(40)))
    assert all(r["mode"] == "work" for r in results)


async def test_card_updates_land_in_well_under_50_ms(g: GlassesClient) -> None:
    """The reply arrives only after the daemon has handed the card to the compositor."""
    cid = await g.show_card("latency", "x")
    times = []
    for i in range(30):
        t0 = time.perf_counter()
        await g.update_card(cid, body=f"update {i}")
        times.append((time.perf_counter() - t0) * 1000)
    print(f"\ncard update round trip: p50 {statistics.median(times):.2f} ms, max {max(times):.2f} ms")
    assert statistics.median(times) < 50, f"median {statistics.median(times):.1f} ms"
    assert max(times) < 250, f"worst {max(times):.1f} ms"
    state = await g.call("get_compositor_state")
    assert state["overlay"]["cards"][0]["body"] == "update 29"


async def test_calls_after_the_daemon_goes_away_fail_cleanly(stack) -> None:  # type: ignore[no-untyped-def]
    c = GlassesClient(port=stack.port, token_file=stack.token_file, timeout=2)
    await c.connect()
    await c.close()
    with pytest.raises(ConnectionFailed):
        await c.get_status()
