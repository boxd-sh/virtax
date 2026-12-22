"""The SDK's types read from the wire's messages and written into them, by each dataclass's own type hints.

A field of a dataclass is the field of the same name in the message (a trailing _ is dropped: from_ is from, and
field(metadata={"wire": NAME}) names another). What the hint says decides the rest:
  - str, int, bool, bytes, an id: the value as it is, for a str with no presence on the wire "" being None when the
    hint allows None;
  - a Literal of words: the enum's value as its word (virtax._words);
  - datetime: a google.protobuf.Timestamp, in UTC; timedelta: a whole number of the unit the field's metadata names
    ("seconds" or "millis");
  - X | None: the field left out when it has presence on the wire and is not set;
  - tuple[X, ...]: a repeated field; dict[str, X]: a map;
  - a dataclass: the message, read the same way;
  - one of several dataclasses: a oneof, its metadata naming the oneof; each kind is the dataclass whose `wire`
    ClassVar is the name of the oneof's field that is set, read from that field's message or, for a field that is no
    message, made of its value alone.
Writing does the same the other way, and refuses a number as virtax._given does, naming the field by its path.
"""

from __future__ import annotations

import dataclasses
import types
import typing
from collections.abc import Mapping
from datetime import datetime, timedelta, timezone
from typing import Any, TypeVar, Union, cast, get_args, get_origin

from google.protobuf.descriptor import FieldDescriptor as _FieldDescriptor
from google.protobuf.message import Message
from google.protobuf.timestamp_pb2 import Timestamp

from . import _given
from ._words import number, word

T = TypeVar("T")

FieldDescriptor: Any = _FieldDescriptor
"""A field's descriptor, of whichever of protobuf's two implementations is loaded."""

NoneType = type(None)


def _unwrap(hint: Any) -> Any:
    while hasattr(hint, "__supertype__"):
        hint = hint.__supertype__
    return hint


def _members(hint: Any) -> tuple[Any, ...]:
    origin = get_origin(hint)
    if origin is Union or origin is types.UnionType:
        return get_args(hint)
    return (hint,)


def _optional(hint: Any) -> tuple[Any, bool]:
    members = _members(hint)
    if NoneType in members:
        rest = tuple(one for one in members if one is not NoneType)
        return (rest[0] if len(rest) == 1 else Union[rest]), True  # noqa: UP007
    return hint, False


_HINTS: dict[object, dict[str, Any]] = {}


def _hints(cls: object) -> dict[str, Any]:
    found = _HINTS.get(cls)
    if found is None:
        found = typing.get_type_hints(cls)
        _HINTS[cls] = found
    return found


def wire_name(field: dataclasses.Field[Any]) -> str:
    named = field.metadata.get("wire")
    if isinstance(named, str):
        return named
    return field.name[:-1] if field.name.endswith("_") else field.name


def _is_kinds(hint: Any) -> bool:
    members = _members(hint)
    return len(members) > 1 and any(dataclasses.is_dataclass(one) for one in members)


def decode(cls: type[T], message: Message, **given: Any) -> T:
    """CLS read from MESSAGE; a field GIVEN is as given, for what the wire carries in a shape of its own."""
    hints = _hints(cls)
    descriptor = message.DESCRIPTOR
    values: dict[str, Any] = dict(given)
    for field in dataclasses.fields(cast(Any, cls)):
        if not field.init or field.name in given:
            continue
        hint = hints[field.name]
        oneof = field.metadata.get("oneof")
        if isinstance(oneof, str):
            values[field.name] = _oneof(hint, message, oneof)
            continue
        name = wire_name(field)
        wire = descriptor.fields_by_name.get(name)
        if wire is None:
            raise TypeError(f"{cls.__name__}.{field.name}: the message {descriptor.full_name} has no field {name}")
        values[field.name] = _read(hint, message, wire, field.metadata)
    return cls(**values)


def _oneof(hint: Any, message: Message, oneof: str) -> Any:
    inner, optional = _optional(hint)
    which = message.WhichOneof(oneof)
    if which is None:
        if optional:
            return None
        raise TypeError(f"{message.DESCRIPTOR.full_name}: the oneof {oneof} is not set")
    wire = message.DESCRIPTOR.fields_by_name[which]
    for kind in _members(inner):
        if dataclasses.is_dataclass(kind) and getattr(kind, "wire", None) == which:
            kind_cls = cast(type, kind)
            if wire.message_type is not None:
                return decode(kind_cls, getattr(message, which))
            only = dataclasses.fields(kind_cls)[0]
            return kind_cls(**{only.name: _read(_hints(kind_cls)[only.name], message, wire, only.metadata)})
    for kind in _members(inner):
        if not dataclasses.is_dataclass(kind):
            return _read(kind, message, wire, {})
    raise TypeError(f"{message.DESCRIPTOR.full_name}: no kind of {hint} is the field {which}")


def _read(hint: Any, message: Message, wire: Any, metadata: Mapping[str, object]) -> Any:
    inner, optional = _optional(hint)
    value = getattr(message, wire.name)
    if wire.message_type is not None and wire.message_type.GetOptions().map_entry:
        _, item = get_args(_unwrap(inner))
        value_field = wire.message_type.fields_by_name["value"]
        return {key: _value(item, one, value_field, metadata) for key, one in value.items()}
    if wire.is_repeated:
        (item, *_) = get_args(_unwrap(inner)) or (Any,)
        return tuple(_value(item, one, wire, metadata) for one in value)
    if wire.has_presence and not message.HasField(wire.name):
        if optional:
            return None
        if wire.message_type is not None and dataclasses.is_dataclass(_unwrap(inner)):
            return decode(cast(type, _unwrap(inner)), value)
    if optional and not wire.has_presence and wire.type == FieldDescriptor.TYPE_STRING and value == "":
        return None
    return _value(inner, value, wire, metadata)


def _value(hint: Any, value: Any, wire: Any, metadata: Mapping[str, object]) -> Any:
    hint = _unwrap(hint)
    if wire.enum_type is not None:
        return word(wire.enum_type, value)
    if hint is datetime:
        stamp = cast(Timestamp, value)
        return datetime.fromtimestamp(stamp.seconds, timezone.utc) + timedelta(microseconds=stamp.nanos // 1000)
    if hint is timedelta:
        unit = metadata.get("unit", "seconds")
        return timedelta(milliseconds=value) if unit == "millis" else timedelta(seconds=value)
    if dataclasses.is_dataclass(hint):
        return decode(cast(type, hint), value)
    if wire.message_type is not None and get_origin(hint) is None and hint in (dict, Any, object):
        return value
    return value


def encode(message: Message, value: object, path: str = "") -> None:
    """VALUE, a dataclass, written into MESSAGE."""
    cls = type(value)
    hints = _hints(cls)
    descriptor = message.DESCRIPTOR
    for field in dataclasses.fields(cast(Any, value)):
        if not field.init:
            continue
        hint = hints[field.name]
        one = getattr(value, field.name)
        at = f"{path}{field.name}"
        oneof = field.metadata.get("oneof")
        if isinstance(oneof, str):
            if one is not None:
                _write_oneof(message, oneof, one, at)
            continue
        if one is None:
            continue
        name = wire_name(field)
        wire = descriptor.fields_by_name.get(name)
        if wire is None:
            raise TypeError(f"{cls.__name__}.{field.name}: the message {descriptor.full_name} has no field {name}")
        put(message, wire, hint, one, at, field.metadata)


def _write_oneof(message: Message, oneof: str, value: object, at: str) -> None:
    fields = message.DESCRIPTOR.oneofs_by_name[oneof].fields
    if dataclasses.is_dataclass(value):
        which = getattr(value, "wire", None)
        wire = next((one for one in fields if one.name == which), None)
        if wire is None:
            raise TypeError(f"{at}: {type(value).__name__} is no kind of it")
        if wire.message_type is not None:
            target = getattr(message, wire.name)
            target.SetInParent()
            encode(target, value, f"{at}.")
        else:
            only = dataclasses.fields(value)[0]
            put(message, wire, _hints(type(value))[only.name], getattr(value, only.name), at, only.metadata)
        return
    kinds = {str: FieldDescriptor.TYPE_STRING, bytes: FieldDescriptor.TYPE_BYTES, bool: FieldDescriptor.TYPE_BOOL}
    wanted = kinds.get(type(value), FieldDescriptor.TYPE_UINT64 if isinstance(value, int) else None)
    wire = next((one for one in fields if one.message_type is None and one.type == wanted), None)
    if wire is None:
        raise TypeError(f"{at}: {value!r} is no kind of it")
    put(message, wire, type(value), value, at)


def put(
    message: Message,
    wire: Any,
    hint: Any,
    value: Any,
    at: str,
    metadata: Mapping[str, object] | None = None,
) -> None:
    """VALUE written into the field WIRE of MESSAGE."""
    metadata = metadata or {}
    inner, _ = _optional(hint)
    if wire.message_type is not None and wire.message_type.GetOptions().map_entry:
        if not isinstance(value, Mapping):
            raise TypeError(f"{at} must be a mapping, not {value!r}")
        _, item = get_args(_unwrap(inner)) or (str, Any)
        target = getattr(message, wire.name)
        value_field = wire.message_type.fields_by_name["value"]
        for key, one in value.items():
            _given.text(f"{at} key", key)
            if value_field.message_type is not None:
                encode(target[key], one, f"{at}[{key!r}].")
            else:
                target[key] = _scalar(value_field, item, one, f"{at}[{key!r}]", metadata)
        return
    if wire.is_repeated:
        if isinstance(value, (str, bytes)) or not isinstance(value, (list, tuple)):
            raise TypeError(f"{at} must be a list, not {value!r}")
        (item, *_) = get_args(_unwrap(inner)) or (Any,)
        target = getattr(message, wire.name)
        for index, one in enumerate(value):
            if wire.message_type is not None:
                if _unwrap(item) is datetime:
                    target.add().CopyFrom(_stamp(one, f"{at}[{index}]"))
                else:
                    encode(target.add(), one, f"{at}[{index}].")
            else:
                target.append(_scalar(wire, item, one, f"{at}[{index}]", metadata))
        return
    if wire.message_type is not None:
        if _unwrap(inner) is datetime:
            getattr(message, wire.name).CopyFrom(_stamp(value, at))
            return
        if not dataclasses.is_dataclass(value):
            raise TypeError(f"{at} must be a {_unwrap(inner)}, not {value!r}")
        target = getattr(message, wire.name)
        target.SetInParent()
        encode(target, value, f"{at}.")
        return
    setattr(message, wire.name, _scalar(wire, inner, value, at, metadata))


def _stamp(value: object, at: str) -> Timestamp:
    if not isinstance(value, datetime):
        raise TypeError(f"{at} must be a datetime, not {value!r}")
    if value.tzinfo is None:
        raise ValueError(f"{at} must say its time zone, as datetime.timezone.utc does: {value!r}")
    stamp = Timestamp()
    stamp.FromDatetime(value)
    return stamp


_LIMITS = {
    FieldDescriptor.TYPE_UINT32: _given.UINT32,
    FieldDescriptor.TYPE_FIXED32: _given.UINT32,
    FieldDescriptor.TYPE_UINT64: _given.UINT64,
    FieldDescriptor.TYPE_FIXED64: _given.UINT64,
}
_SIGNED = {
    FieldDescriptor.TYPE_INT32: (1 << 31) - 1,
    FieldDescriptor.TYPE_SINT32: (1 << 31) - 1,
    FieldDescriptor.TYPE_INT64: _given.INT64,
    FieldDescriptor.TYPE_SINT64: _given.INT64,
}


def _scalar(wire: Any, hint: Any, value: Any, at: str, metadata: Mapping[str, object]) -> Any:
    hint = _unwrap(hint)
    if wire.enum_type is not None:
        return number(wire.enum_type, _given.text(at, value), at)
    if hint is timedelta:
        most = _LIMITS.get(wire.type, _given.UINT64)
        if metadata.get("unit") == "millis":
            return _given.millis(at, value, most)
        return _given.seconds(at, value, most)
    if wire.type in _LIMITS:
        return _given.whole(at, value, _LIMITS[wire.type])
    if wire.type in _SIGNED:
        most = _SIGNED[wire.type]
        return _given.whole(at, value, most, -most - 1)
    if wire.type == FieldDescriptor.TYPE_BOOL:
        return _given.flag(at, value)
    if wire.type == FieldDescriptor.TYPE_STRING:
        return _given.text(at, value)
    if wire.type == FieldDescriptor.TYPE_BYTES:
        if not isinstance(value, (bytes, bytearray, memoryview)):
            raise TypeError(f"{at} must be bytes, not {value!r}")
        return bytes(value)
    if wire.type in (FieldDescriptor.TYPE_DOUBLE, FieldDescriptor.TYPE_FLOAT):
        if isinstance(value, bool) or not isinstance(value, (int, float)):
            raise TypeError(f"{at} must be a number, not {value!r}")
        return float(value)
    raise TypeError(f"{at}: the wire's type {wire.type} is not one the SDK writes")


def field_of(message: Message | type[Message], name: str) -> Any:
    return message.DESCRIPTOR.fields_by_name[name]


def given(message: Message, at: str, name: str, hint: Any, value: object, unit: str | None = None) -> None:
    """A request's own field NAME set from VALUE, refused as virtax._given refuses it, naming the field AT."""
    if value is None:
        return
    put(message, field_of(message, name), hint, value, at, {"unit": unit} if unit else {})
