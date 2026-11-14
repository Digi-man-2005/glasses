"""Exceptions raised by the SDK."""

from __future__ import annotations


class GlassesError(Exception):
    """The daemon answered a call with a JSON-RPC error.

    ``code`` follows the API: -32601 unknown method, -32602 bad parameters,
    -32001 no glasses connected, -32000 anything else.
    """

    def __init__(self, code: int, message: str, method: str = "") -> None:
        super().__init__(f"{method + ': ' if method else ''}{message} (code {code})")
        self.code = code
        self.message = message
        self.method = method

    @property
    def no_device(self) -> bool:
        return self.code == -32001


class ConnectionFailed(Exception):
    """glassesd could not be reached (not running, wrong port, or the connection dropped)."""


class AuthError(ConnectionFailed):
    """The daemon refused the token (missing, wrong, or the request looked like a browser's)."""
