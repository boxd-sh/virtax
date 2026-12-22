"""What client.fs takes and answers."""

from __future__ import annotations

from dataclasses import dataclass
from datetime import datetime
from typing import ClassVar, Literal

from .inside import Chunk

__all__ = ["Entry", "EntryType", "Read", "Sent"]

EntryType = Literal["file", "directory", "symlink", "other"]


@dataclass(frozen=True, slots=True, kw_only=True)
class Entry:
    """What is at a path inside a machine.

    A word of the API this SDK does not know, as a newer cluster may send, is given as the number it is sent as,
    in text ("7"); the wire's first value, where the wire names it so, as "unspecified".
    """

    wire: ClassVar[str] = "entry"
    name: bytes
    """Its name in its directory."""
    path: bytes
    """The path as it was given, or, in a list, the directory's path joined with the name."""
    type: EntryType | str
    """What the entry itself is: a symlink is a symlink."""
    target: EntryType | str | None
    """What it is after following symlinks; the same as type for anything but a symlink, and none for a symlink that
    leads nowhere or in a circle."""
    size: int
    """Of what the entry resolves to, in bytes; a symlink that leads nowhere has its own."""
    mode: int
    """The permission bits, such as 0o644."""
    modified: datetime
    uid: int
    gid: int
    symlink: bytes | None
    """What a symlink points to, as it is stored."""


@dataclass(frozen=True, slots=True, kw_only=True)
class Sent:
    """Said last: how many bytes were sent, so that a stream cut short is never taken for the whole file."""

    wire: ClassVar[str] = "end"
    sent: int


Read = Entry | Chunk | Sent
"""What a read says: first the file's entry, then its bytes, then how many were sent."""
