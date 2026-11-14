"""Start a real glasses-sim and glassesd for the tests (no hardware, no mocks of the API)."""

from __future__ import annotations

import os
import socket
import subprocess
import sys
import tempfile
import time
from pathlib import Path
from typing import Iterator, NamedTuple

import pytest
import pytest_asyncio

from glasses import GlassesClient

ROOT = Path(__file__).resolve().parents[3]


class Stack(NamedTuple):
    port: int
    token_file: Path
    sim_port: int
    daemon: "subprocess.Popen[bytes]"
    sim: "subprocess.Popen[bytes]"


def _free_port() -> int:
    with socket.socket() as s:
        s.bind(("127.0.0.1", 0))
        return int(s.getsockname()[1])


def _bin(name: str) -> Path:
    exe = name + (".exe" if sys.platform.startswith("win") else "")
    base = Path(os.environ.get("GLASSES_BIN_DIR", ROOT / "target" / "debug"))
    return base / exe


def _require_binaries() -> None:
    missing = [n for n in ("glassesd", "glasses-sim") if not _bin(n).exists()]
    if not missing:
        return
    msg = f"missing {', '.join(missing)} in {_bin('glassesd').parent}: run `cargo build -p glassesd -p glasses-sim` (or set GLASSES_BIN_DIR)"
    if os.environ.get("GLASSES_REQUIRE_BINARIES"):
        pytest.fail(msg)
    pytest.skip(msg)


@pytest.fixture(scope="session")
def stack() -> Iterator[Stack]:
    _require_binaries()
    tmp = Path(tempfile.mkdtemp(prefix="glasses-sdk-test-"))
    sim_port, api_port = _free_port(), _free_port()
    cfg = tmp / "glassesd.toml"
    cfg.write_text(f'config_dir = "{(tmp / "cfg").as_posix()}"\n[api]\nport = {api_port}\n[device]\nsim_addr = "127.0.0.1:{sim_port}"\nstart_mode = "work"\n')
    token_file = tmp / "cfg" / "token"
    stdin = subprocess.PIPE  # the sim exits when its console closes: keep it open
    sim = subprocess.Popen([str(_bin("glasses-sim")), "--port", str(sim_port)], stdin=stdin, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    time.sleep(0.3)
    daemon = subprocess.Popen([str(_bin("glassesd")), "--config", str(cfg)], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    try:
        deadline = time.time() + 20
        while time.time() < deadline:
            if token_file.exists():
                try:
                    with socket.create_connection(("127.0.0.1", api_port), timeout=0.5):
                        break
                except OSError:
                    pass
            time.sleep(0.1)
        else:
            raise RuntimeError("glassesd did not start")
        yield Stack(api_port, token_file, sim_port, daemon, sim)
    finally:
        for p in (daemon, sim):
            p.terminate()
        for p in (daemon, sim):
            try:
                p.wait(timeout=5)
            except subprocess.TimeoutExpired:
                p.kill()


@pytest_asyncio.fixture
async def g(stack: Stack) -> GlassesClient:  # type: ignore[misc]
    """A connected client; waits until the daemon has the (simulated) glasses and is in WORK."""
    client = GlassesClient(port=stack.port, token_file=stack.token_file)
    await client.connect()
    deadline = time.time() + 10
    while time.time() < deadline:
        st = await client.get_status()
        if st.get("connected") and st.get("mode") == "work":
            break
        await _sleep(0.1)
    else:
        raise RuntimeError(f"daemon never reached WORK: {st}")
    await client.clear_overlay()
    await client.set_work_layout("single")
    yield client
    await client.close()


async def _sleep(s: float) -> None:
    import asyncio

    await asyncio.sleep(s)
