"""Async client for the glassesd local API (JSON-RPC 2.0 over a loopback WebSocket)."""

from __future__ import annotations

import asyncio
import base64
import json
import os
import sys
from pathlib import Path
from typing import Any, AsyncIterator, Awaitable, Callable, Dict, List, Optional, Union

import websockets

from .errors import AuthError, ConnectionFailed, GlassesError
from .types import CardStyle, Event, Layout, Mode, Offsets, Pattern, Preset, ScaleMode, Status, VideoFormat

DEFAULT_PORT = 47810

ImageLike = Union[bytes, str, "os.PathLike[str]"]


def default_token_path() -> Path:
    """Where glassesd keeps its API token (override with ``GLASSES_TOKEN_FILE``)."""
    env = os.environ.get("GLASSES_TOKEN_FILE")
    if env:
        return Path(env)
    home = Path.home()
    if sys.platform == "darwin":
        return home / "Library" / "Application Support" / "glasses" / "token"
    if sys.platform.startswith("win"):
        return Path(os.environ.get("APPDATA", str(home))) / "glasses" / "token"
    return Path(os.environ.get("XDG_CONFIG_HOME", str(home / ".config"))) / "glasses" / "token"


def _image_b64(image: ImageLike) -> str:
    """PNG/JPEG bytes, a file path, or an already-base64 string -> base64 text."""
    if isinstance(image, bytes):
        return base64.b64encode(image).decode("ascii")
    if isinstance(image, os.PathLike) or (isinstance(image, str) and os.path.exists(image)):
        return base64.b64encode(Path(image).read_bytes()).decode("ascii")
    return str(image)  # assume it is base64 already


class GlassesClient:
    """Talk to a running ``glassesd``.

    >>> async with GlassesClient() as g:
    ...     card_id = await g.show_card("Build finished", "All **93 tests** pass.", ttl_ms=8000)

    The token is read from ``token_file`` (default: the per-user file glassesd creates), or pass
    ``token`` directly. Only 127.0.0.1 is ever contacted.
    """

    def __init__(
        self,
        *,
        port: int = DEFAULT_PORT,
        token: Optional[str] = None,
        token_file: Union[str, "os.PathLike[str]", None] = None,
        timeout: float = 5.0,
    ) -> None:
        self.port = port
        self._token = token
        self._token_file = Path(token_file) if token_file else None
        self.timeout = timeout
        self._ws: Any = None
        self._next_id = 1
        self._pending: Dict[int, "asyncio.Future[Any]"] = {}
        self._reader: Optional["asyncio.Task[None]"] = None
        self._events: List["asyncio.Queue[Optional[Event]]"] = []
        self._handlers: Dict[str, List[Callable[[Dict[str, Any]], Union[None, Awaitable[None]]]]] = {}
        self._closed_reason: Optional[str] = None

    # ---- connection -------------------------------------------------------------------------

    def _load_token(self) -> str:
        if self._token:
            return self._token
        path = self._token_file or default_token_path()
        try:
            return path.read_text().strip()
        except OSError as e:
            raise ConnectionFailed(f"cannot read the API token at {path}: {e} (is glassesd running?)") from e

    async def connect(self) -> "GlassesClient":
        token = self._load_token()
        uri = f"ws://127.0.0.1:{self.port}/"
        headers = {"Authorization": f"Bearer {token}"}  # never in the URL
        async def _open():
            # the header argument is called additional_headers in websockets >= 14 and extra_headers before
            try:
                return await websockets.connect(uri, additional_headers=headers, max_size=8 * 1024 * 1024)
            except TypeError:
                return await websockets.connect(uri, extra_headers=headers, max_size=8 * 1024 * 1024)

        try:
            self._ws = await asyncio.wait_for(_open(), self.timeout)
        except (OSError, asyncio.TimeoutError) as e:
            raise ConnectionFailed(f"cannot connect to glassesd on 127.0.0.1:{self.port}: {e}") from e
        except Exception as e:  # websockets.InvalidStatus / InvalidHandshake across versions
            status = getattr(getattr(e, "response", None), "status_code", None) or getattr(getattr(e, "response", None), "status", None)
            if status in (401, 403):
                raise AuthError("glassesd refused the token (missing, wrong, or not a native client)") from e
            raise ConnectionFailed(f"cannot connect to glassesd on 127.0.0.1:{self.port}: {e}") from e
        self._closed_reason = None
        self._reader = asyncio.ensure_future(self._read_loop())
        return self

    async def close(self) -> None:
        if self._ws is not None:
            await self._ws.close()
        if self._reader is not None:
            try:
                await self._reader
            except Exception:
                pass
        self._fail_pending("closed")

    async def __aenter__(self) -> "GlassesClient":
        return await self.connect()

    async def __aexit__(self, *exc: Any) -> None:
        await self.close()

    def _fail_pending(self, reason: str) -> None:
        self._closed_reason = reason
        for fut in self._pending.values():
            if not fut.done():
                fut.set_exception(ConnectionFailed(f"connection to glassesd lost ({reason})"))
        self._pending.clear()
        for q in self._events:
            q.put_nowait(None)

    async def _read_loop(self) -> None:
        try:
            async for raw in self._ws:
                msg = json.loads(raw)
                if "id" in msg and msg["id"] is not None:
                    fut = self._pending.pop(msg["id"], None)
                    if fut is not None and not fut.done():
                        if "error" in msg:
                            e = msg["error"]
                            fut.set_exception(GlassesError(int(e.get("code", -32000)), str(e.get("message", "")), getattr(fut, "_method", "")))
                        else:
                            fut.set_result(msg.get("result"))
                elif "method" in msg:
                    ev: Event = {"name": msg["method"], "params": msg.get("params") or {}}
                    for q in self._events:
                        q.put_nowait(ev)
                    for cb in self._handlers.get(ev["name"], []):
                        res = cb(ev["params"])
                        if asyncio.iscoroutine(res):
                            asyncio.ensure_future(res)
        except Exception as e:  # connection dropped
            self._fail_pending(str(e) or type(e).__name__)
            return
        self._fail_pending("closed by the daemon")

    # ---- raw calls and events ---------------------------------------------------------------

    async def call(self, method: str, **params: Any) -> Any:
        """Call any API method. Unknown parameters are errors on the daemon side."""
        if self._ws is None or self._closed_reason:
            raise ConnectionFailed(f"not connected to glassesd ({self._closed_reason or 'call connect() first'})")
        rid = self._next_id
        self._next_id += 1
        fut: "asyncio.Future[Any]" = asyncio.get_event_loop().create_future()
        fut._method = method  # type: ignore[attr-defined]
        self._pending[rid] = fut
        await self._ws.send(json.dumps({"jsonrpc": "2.0", "id": rid, "method": method, "params": {k: v for k, v in params.items() if v is not None}}))
        try:
            return await asyncio.wait_for(fut, self.timeout)
        except asyncio.TimeoutError:
            self._pending.pop(rid, None)
            raise ConnectionFailed(f"{method}: no reply from glassesd within {self.timeout}s") from None

    async def events(self) -> AsyncIterator[Event]:
        """Notifications from the daemon (``mode_changed``, ``card_dismissed``, ``ring_event``, ...).
        The iterator ends when the connection closes."""
        q: "asyncio.Queue[Optional[Event]]" = asyncio.Queue()
        self._events.append(q)
        try:
            while True:
                ev = await q.get()
                if ev is None:
                    return
                yield ev
        finally:
            self._events.remove(q)

    def on(self, event: str, callback: Callable[[Dict[str, Any]], Union[None, Awaitable[None]]]) -> None:
        """Call ``callback(params)`` for every ``event`` notification."""
        self._handlers.setdefault(event, []).append(callback)

    # ---- status and modes -------------------------------------------------------------------

    async def get_status(self) -> Status:
        return await self.call("get_status")  # type: ignore[no-any-return]

    async def set_mode(self, mode: Mode) -> Mode:
        """OFF -> WORK, WORK <-> GAME, any -> OFF. Returns the new mode."""
        return (await self.call("set_mode", mode=mode))["mode"]  # type: ignore[no-any-return]

    async def toggle_work_game(self) -> Mode:
        """WORK -> GAME, GAME -> WORK, OFF -> WORK."""
        cur = (await self.get_status())["mode"]
        return await self.set_mode("game" if cur == "work" else "work")

    async def set_dimming(self, permille: int) -> int:
        return (await self.call("set_dimming", permille=permille))["applied_permille"]  # type: ignore[no-any-return]

    async def set_brightness(self, permille: int) -> int:
        return (await self.call("set_brightness", permille=permille))["applied_permille"]  # type: ignore[no-any-return]

    async def set_video_format(self, fmt: VideoFormat, *, force: bool = False) -> None:
        await self.call("set_video_format", format=fmt, force=force or None)

    # ---- overlay: cards, strips, toasts -----------------------------------------------------

    async def show_card(
        self,
        title: str,
        body: str = "",
        *,
        image: Optional[ImageLike] = None,
        ttl_ms: Optional[int] = None,
        id: Optional[str] = None,
        style: CardStyle = "card",
    ) -> str:
        """Show an assistant card (short markdown body: bold, italics, `code`, lists).
        Giving an existing ``id`` replaces that card in place. Returns the card id."""
        r = await self.call("show_card", title=title, body=body, image_b64=_image_b64(image) if image is not None else None, ttl_ms=ttl_ms, id=id, style=style if style != "card" else None)
        return r["id"]  # type: ignore[no-any-return]

    async def update_card(self, id: str, *, title: Optional[str] = None, body: Optional[str] = None, image: Optional[ImageLike] = None, ttl_ms: Optional[int] = None) -> None:
        await self.call("update_card", id=id, title=title, body=body, image_b64=_image_b64(image) if image is not None else None, ttl_ms=ttl_ms)

    async def dismiss_card(self, id: str) -> None:
        await self.call("dismiss_card", id=id)

    async def notify(self, text: str, *, ttl_ms: Optional[int] = None) -> str:
        """A toast along the lower edge. Returns its id."""
        return (await self.call("notify", text=text, ttl_ms=ttl_ms))["id"]  # type: ignore[no-any-return]

    async def clear_overlay(self) -> None:
        await self.call("clear_overlay")

    # ---- WORK layout, sources, focus --------------------------------------------------------

    async def set_work_layout(self, preset: Optional[Preset] = None, *, monitors: Optional[List[Dict[str, Any]]] = None, overlay_disparity_px: Optional[int] = None) -> Layout:
        """Switch to a preset (``single``/``two``/``three``, keeping what each monitor shows) or give a full list of monitors."""
        r = await self.call("set_work_layout", preset=preset, monitors=monitors, overlay_disparity_px=overlay_disparity_px)
        return r["layout"]  # type: ignore[no-any-return]

    async def next_layout(self) -> Preset:
        return (await self.call("next_layout"))["preset"]  # type: ignore[no-any-return]

    async def set_source(self, monitor: int, source: str) -> Layout:
        """``source``: ``"none"``, ``"display:0"`` or ``"window:Some Title"``. Nothing is captured for a monitor without a source."""
        return (await self.call("set_source", monitor=monitor, source=source))["layout"]  # type: ignore[no-any-return]

    async def set_scale_mode(self, mode: ScaleMode, *, monitor: Optional[int] = None) -> Layout:
        return (await self.call("set_scale_mode", mode=mode, monitor=monitor))["layout"]  # type: ignore[no-any-return]

    async def pan_monitor(self, monitor: int, dx: int, dy: int) -> None:
        await self.call("pan_monitor", monitor=monitor, dx=dx, dy=dy)

    async def set_focus(self, monitor: int) -> None:
        await self.call("set_focus", monitor=monitor)

    # ---- patterns, alignment, input ---------------------------------------------------------

    async def set_pattern(self, name: Union[Pattern, str]) -> None:
        """Show a test pattern (``"off"`` clears it). Needs WORK mode."""
        await self.call("set_pattern", name=name)

    async def set_eye_offsets(self, left_x: int, left_y: int, right_x: int, right_y: int, *, save: bool = True) -> Offsets:
        r = await self.call("set_eye_offsets", left_x=left_x, left_y=left_y, right_x=right_x, right_y=right_y, save=save)
        return r["offsets"]  # type: ignore[no-any-return]

    async def inject_input(self, kind: str) -> None:
        """Feed a ring event (``tap``, ``double_tap``, ``long_press``, ``swipe_next``, ``swipe_prev``) from your own ring stack."""
        await self.call("inject_input", kind=kind)

    async def recentre(self) -> None:
        await self.call("recentre")
