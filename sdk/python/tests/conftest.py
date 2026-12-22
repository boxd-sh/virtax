"""The Python SDK's tests: both clients against the fake of control the TypeScript SDK's tests use, started once."""

from __future__ import annotations

import os
import socket
import subprocess
from collections.abc import Iterator
from pathlib import Path

import pytest

from virtax._dial import dialing

HERE = Path(__file__).parent
TYPESCRIPT = HERE.parent.parent / "typescript"


def _free_port() -> int:
    with socket.socket() as probe:
        probe.bind(("127.0.0.1", 0))
        return int(probe.getsockname()[1])


@pytest.fixture(scope="session")
def control() -> Iterator[str]:
    """The fake control node's address; both clients dial it."""
    port = _free_port()
    process = subprocess.Popen(
        ["bun", "run", str(HERE / "control.ts")],
        cwd=TYPESCRIPT,
        env={**os.environ, "PORT": str(port)},
        stdout=subprocess.PIPE,
        text=True,
    )
    assert process.stdout is not None
    line = process.stdout.readline()
    assert line.strip() == "listening", line
    before = dialing.port
    dialing.port = port
    try:
        yield "127.0.0.1"
    finally:
        dialing.port = before
        process.terminate()
        process.wait(timeout=30)
