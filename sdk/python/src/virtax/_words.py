"""The spec's words for the values of the wire's enums: ARCHITECTURE_X86_64 is "x86-64", PHASE_RUNNING "running".

A value is named by the enum's own name in capitals and an underscore before it, as Protocol Buffers names values,
or else by what every value of the enum begins with; what follows is the word, in lower case with hyphens.
"""

from __future__ import annotations

import re
from functools import cache

from google.protobuf.descriptor import EnumDescriptor


@cache
def _prefix(enum: EnumDescriptor) -> str:
    names = [value.name for value in enum.values]
    own = re.sub(r"([a-z0-9])([A-Z])", r"\1_\2", enum.name).upper() + "_"
    if all(name.startswith(own) for name in names):
        return own
    prefix = names[0] if names else ""
    for name in names[1:]:
        while not name.startswith(prefix):
            cut = prefix.rfind("_", 0, len(prefix) - 1)
            prefix = prefix[: cut + 1] if cut >= 0 else ""
    if len(names) == 1:
        cut = prefix.rfind("_", 0, len(prefix) - 1)
        prefix = prefix[: cut + 1] if cut >= 0 else ""
    return prefix


@cache
def words(enum: EnumDescriptor) -> dict[int, str]:
    """Each value's number and its word."""
    prefix = _prefix(enum)
    return {value.number: value.name[len(prefix) :].lower().replace("_", "-") for value in enum.values}


@cache
def numbers(enum: EnumDescriptor) -> dict[str, int]:
    return {word: number for number, word in words(enum).items()}


def word(enum: EnumDescriptor, number: int) -> str:
    """The word for NUMBER; one this SDK does not know, which a newer cluster may send, is given as the number."""
    return words(enum).get(number, str(number))


def number(enum: EnumDescriptor, said: str, field: str) -> int:
    """The number of the word SAID, for FIELD; a word that is none of the enum's is refused, naming the field."""
    found = numbers(enum).get(said)
    if found is None:
        known = ", ".join(repr(one) for one in numbers(enum))
        raise ValueError(f"{field}: {said!r} is not one of {known}")
    return found
