"""What client.inside takes and answers."""

from __future__ import annotations

import builtins
from dataclasses import dataclass
from datetime import datetime
from typing import ClassVar, Literal

__all__ = [
    "Chunk",
    "End",
    "Errors",
    "Exited",
    "Joined",
    "Line",
    "Missed",
    "Output",
    "Resize",
    "Signal",
    "SignalName",
    "Signalled",
    "Taken",
    "Terminal",
    "Typed",
    "Written",
]


@dataclass(frozen=True, slots=True, kw_only=True)
class Chunk:
    """Bytes, as a stream carries them."""

    wire: ClassVar[str] = "bytes"
    bytes: builtins.bytes


@dataclass(frozen=True, slots=True, kw_only=True)
class Terminal:
    """A terminal the command is given; what it writes as errors then comes with its output."""

    columns: int
    rows: int


@dataclass(frozen=True, slots=True, kw_only=True)
class Resize:
    """The command's terminal is now this large."""

    wire: ClassVar[str] = "resize"
    columns: int
    rows: int


SignalName = Literal["int", "term", "kill", "hup"]


@dataclass(frozen=True, slots=True, kw_only=True)
class Signal:
    """A signal sent to the command.

    A word of the API this SDK does not know, as a newer cluster may send, is given as the number it is sent as,
    in text ("7"); the wire's first value, where the wire names it so, as "unspecified".
    """

    wire: ClassVar[str] = "signal"
    signal: SignalName | str


@dataclass(frozen=True, slots=True, kw_only=True)
class End:
    """Nothing more will be typed."""

    wire: ClassVar[str] = "end"


Typed = Chunk | Resize | Signal | End
"""What is sent to a command: its input, its terminal's size, a signal, or that nothing more will be typed."""


@dataclass(frozen=True, slots=True, kw_only=True)
class Output:
    """What the command wrote on its output."""

    bytes: builtins.bytes


@dataclass(frozen=True, slots=True, kw_only=True)
class Errors:
    """What the command wrote on its errors."""

    bytes: builtins.bytes


@dataclass(frozen=True, slots=True, kw_only=True)
class Exited:
    """The command ended with this code: the last thing said."""

    code: int


@dataclass(frozen=True, slots=True, kw_only=True)
class Signalled:
    """The command was ended by this signal: the last thing said."""

    signal: str


@dataclass(frozen=True, slots=True, kw_only=True)
class Taken:
    """Another caller joined the command, which runs on: the last thing said to the caller that had it, so that it
    can tell being taken over from a call that broke."""


@dataclass(frozen=True, slots=True, kw_only=True)
class Joined:
    """The first thing said to a join: how many bytes of what was typed the command has read, so that the caller types
    again from there and nothing typed is lost or given twice (AsyncCommand.join_again does it)."""

    read: int


@dataclass(frozen=True, slots=True, kw_only=True)
class Missed:
    """Said to a join right after Joined, only when what the caller had not yet had of what the command wrote is no
    longer all kept: so many bytes of it are gone, and what follows is not whole."""

    gone: int


Written = Output | Errors | Exited | Signalled | Taken | Joined | Missed
"""What a command says as it runs, ending with how it ended (Exited or Signalled) or that another caller took it; a
join is first told Joined, and Missed when what it had not had is no longer all kept."""


@dataclass(frozen=True, slots=True, kw_only=True)
class Line:
    """A line the machine's command wrote.

    A word of the API this SDK does not know, as a newer cluster may send, is given as the number it is sent as,
    in text ("7"); the wire's first value, where the wire names it so, as "unspecified".
    """

    at: datetime
    stream: Literal["output", "errors"] | str
    line: str
