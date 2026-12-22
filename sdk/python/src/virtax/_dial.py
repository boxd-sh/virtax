"""Where a client dials, kept apart so that the SDK's own tests can point both clients at a fake control node."""

from __future__ import annotations

from dataclasses import dataclass


@dataclass
class Dialing:
    port: int = 7400
    """The port of the control API on every control node."""
    outside_port: int = 443
    """The port of the API as the outside reaches it."""
    outside_roots: bytes | None = None
    """The certificates the outside API's is checked against, when not the system's own."""
    outside_fake: str | None = None
    """An address reached in place of the outside API's name, without TLS: only the SDK's own tests set it."""


dialing = Dialing()
