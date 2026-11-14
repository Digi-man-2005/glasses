"""Typed shapes of the values the API returns. They are plain dicts at runtime."""

from __future__ import annotations

import sys
from typing import Any, Dict, List, Optional

if sys.version_info >= (3, 11):
    from typing import Literal, NotRequired, TypedDict
else:  # pragma: no cover - exercised on 3.9/3.10
    from typing import Literal, TypedDict

    NotRequired = Optional  # type: ignore[assignment,misc]

Mode = Literal["off", "work", "game"]
Preset = Literal["single", "two", "three"]
ScaleMode = Literal["fit", "one_to_one"]
VideoFormat = Literal["auto", "two_d", "sbs"]
CardStyle = Literal["card", "strip"]
Pattern = Literal["crosshair", "vertical", "colorbars", "text", "checker", "black", "pacing"]


class Offsets(TypedDict):
    left_x: int
    left_y: int
    right_x: int
    right_y: int


class Monitor(TypedDict):
    source: str  # "none" | "display:N" | "window:TEXT"
    yaw_deg: float
    width_deg: float
    scale: ScaleMode
    pan_x: int
    pan_y: int


class Layout(TypedDict):
    monitors: List[Monitor]
    overlay_disparity_px: int
    preset: Optional[Preset]


class Status(TypedDict, total=False):
    mode: Mode
    connected: bool
    device: Optional[Dict[str, Any]]
    video: Dict[str, Any]
    refresh_hz: int
    thermal: Optional[Dict[str, Any]]
    pattern: Optional[Pattern]
    anchor: bool
    overlay: Dict[str, int]
    work: Dict[str, Any]
    capture: Optional[Dict[str, Any]]
    calibration: Dict[str, Any]
    compositor: Dict[str, Any]
    last_overlay_latency_us: int


class Event(TypedDict):
    """A notification from the daemon, e.g. ``mode_changed`` or ``card_dismissed``."""

    name: str
    params: Dict[str, Any]
