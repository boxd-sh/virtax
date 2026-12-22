"""Numbers sent as they were given, or not at all (the spec's asGiven).

A number the field cannot carry as given is refused before anything is sent, as Python's own libraries refuse an
argument: TypeError for what is not a whole number (a bool is none, nor is a float, even 2.0), ValueError for one
below nothing or more than the field holds, and for a length of time finer than the field counts in. Each names the
field and gives the value back. Nothing is rounded, cut short or sent as nothing.
"""

from __future__ import annotations

from datetime import timedelta

UINT32 = (1 << 32) - 1
UINT64 = (1 << 64) - 1
INT64 = (1 << 63) - 1


def whole(field: str, value: object, most: int = UINT64, least: int = 0) -> int:
    """VALUE as the whole number FIELD carries."""
    if isinstance(value, bool) or not isinstance(value, int):
        raise TypeError(f"{field} must be a whole number, not {value!r}")
    if value < least:
        raise ValueError(f"{field} cannot be below {least}: {value!r}")
    if value > most:
        raise ValueError(f"{field} cannot be more than {most}: {value!r}")
    return value


def uint32(field: str, value: object) -> int:
    return whole(field, value, UINT32)


def uint64(field: str, value: object) -> int:
    return whole(field, value, UINT64)


def seconds(field: str, value: object, most: int = UINT64) -> int:
    """A length of time as the whole seconds FIELD counts in."""
    return _span(field, value, timedelta(seconds=1), "seconds", most)


def millis(field: str, value: object, most: int = UINT64) -> int:
    """A length of time as the whole milliseconds FIELD counts in."""
    return _span(field, value, timedelta(milliseconds=1), "milliseconds", most)


def _span(field: str, value: object, unit: timedelta, units: str, most: int) -> int:
    if not isinstance(value, timedelta):
        raise TypeError(f"{field} must be a datetime.timedelta, not {value!r}")
    if value < timedelta(0):
        raise ValueError(f"{field} cannot be below nothing: {value!r}")
    count, rest = divmod(value, unit)
    if rest:
        raise ValueError(f"{field} counts in whole {units}, and {value!r} is not: it is not rounded")
    if count > most:
        raise ValueError(f"{field} cannot be more than {most} {units}: {value!r}")
    return int(count)


def text(field: str, value: object) -> str:
    if not isinstance(value, str):
        raise TypeError(f"{field} must be a str, not {value!r}")
    return value


def flag(field: str, value: object) -> bool:
    if not isinstance(value, bool):
        raise TypeError(f"{field} must be a bool, not {value!r}")
    return value
