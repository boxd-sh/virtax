"""How a wait on a machine ended: it got there, what was asked was called off, or someone asked for something else."""

from __future__ import annotations

from dataclasses import dataclass
from typing import Literal, TypeAlias

from .machine import Placed

__all__ = ["Arrival", "Arrived", "CalledOff", "Doing", "Overtaken"]

Doing = Literal["move", "hibernation", "start", "run"]
"""What a worker was doing for a machine when it called it off."""


@dataclass(frozen=True, slots=True, kw_only=True)
class Arrived:
    """The machine got there: it is as it is now. A machine that moves has got there once it is on the worker it went
    to and no longer arriving there."""

    machine: Placed


@dataclass(frozen=True, slots=True, kw_only=True)
class CalledOff:
    """What was asked was called off: the machine is where it was, and the cluster says why in its own words.

    A word of the API this SDK does not know, as a newer cluster may send, is given as the number it is sent as,
    in text ("7"); the wire's first value, where the wire names it so, as "unspecified".
    """

    machine: Placed
    doing: Doing | str
    why: str


@dataclass(frozen=True, slots=True, kw_only=True)
class Overtaken:
    """Someone asked for something else of the machine meanwhile, and the wait ended there; for a move, also a machine
    found on a third worker with nothing under way."""

    machine: Placed


Arrival: TypeAlias = Arrived | CalledOff | Overtaken
"""How a wait on a machine ended."""
