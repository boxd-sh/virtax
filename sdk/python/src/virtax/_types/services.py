"""What client.host_service and client.guest_service answer."""

from __future__ import annotations

from dataclasses import dataclass
from typing import Literal, TypeAlias, Union

from .._ids import ImageName, MachineAddress, ServiceName
from .secret import SecretRef

__all__ = ["GuestService", "Hook", "HostService", "Json"]

Json: TypeAlias = Union[str, int, float, bool, list["Json"], dict[str, "Json"], None]  # noqa: UP007
"""A value of JSON, as json.loads gives it."""

Hook = Literal["before-capture", "after-start-from-point", "after-wake"]


@dataclass(frozen=True, slots=True, kw_only=True)
class HostService:
    """A program that runs on every worker, each worker with a copy of its own. A machine reaches the copy on the
    worker it is on, at an address that is the same on every worker; a machine that moves talks to the copy where it
    lands. The service knows the machine by the address the call comes from."""

    name: ServiceName
    at: MachineAddress
    """The address machines reach it at, the same on every worker; no machine has it."""
    image: ImageName
    command: tuple[str, ...]
    """In place of what the image says to run; none when it runs what the image says."""
    args: tuple[str, ...]
    config: Json
    """Whatever the service is to be configured with; None when it is given nothing."""
    variables: dict[str, str | SecretRef]
    """Set in the service's environment when it is started. One that names a secret gets the secret's value, which
    the worker reads when it starts the service."""


@dataclass(frozen=True, slots=True, kw_only=True)
class GuestService:
    """A gRPC server inside an oci machine; virtax carries its calls between the machine and its host, so it opens
    no network port of its own.

    A word of the API this SDK does not know, as a newer cluster may send, is given as the number it is sent as,
    in text ("7"); the wire's first value, where the wire names it so, as "unspecified".
    """

    name: ServiceName
    image: ImageName
    """Where its program and its files come from."""
    command: tuple[str, ...]
    """What init runs."""
    hooks: tuple[Hook | str, ...]
    keeps: str | None
    """A directory inside the machine where the service may keep data. It is on the machine's boot disk, so it is in
    every point of the machine and goes wherever the machine goes."""
