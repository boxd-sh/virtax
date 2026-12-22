"""Every failure of the table is read from a message made by hand with every field set, through the same path a
failure the API sends takes: none can fail to be read, whether or not any other test meets it."""

from __future__ import annotations

import dataclasses
from typing import Any, cast

import grpc
from google.protobuf import any_pb2
from google.protobuf.descriptor import FieldDescriptor
from google.protobuf.message import Message

import virtax
from virtax import _failures, _status

CODES = {
    _failures.InvalidFailure: grpc.StatusCode.INVALID_ARGUMENT,
    _failures.ForbiddenFailure: grpc.StatusCode.PERMISSION_DENIED,
    _failures.MissingFailure: grpc.StatusCode.NOT_FOUND,
    _failures.ConflictFailure: grpc.StatusCode.FAILED_PRECONDITION,
    _failures.ExhaustedFailure: grpc.StatusCode.RESOURCE_EXHAUSTED,
    _failures.UnavailableFailure: grpc.StatusCode.UNAVAILABLE,
}


def _filled(message: Message, depth: int = 0) -> Message:
    """MESSAGE with every field set to a value that is not its default, nested messages filled the same way."""
    for field in message.DESCRIPTOR.fields:
        if field.containing_oneof is not None and message.WhichOneof(field.containing_oneof.name) is not None:
            continue
        if field.message_type is not None:
            if field.message_type.GetOptions().map_entry:
                value_field = field.message_type.fields_by_name["value"]
                if value_field.message_type is None:
                    getattr(message, field.name)["k"] = _scalar(value_field)
                continue
            if depth > 3:
                continue
            target = getattr(message, field.name).add() if field.is_repeated else getattr(message, field.name)
            if field.message_type.full_name == "google.protobuf.Timestamp":
                target.seconds = 1_798_761_600
            else:
                target.SetInParent()
                _filled(target, depth + 1)
        elif field.is_repeated:
            getattr(message, field.name).append(_scalar(field))
        else:
            setattr(message, field.name, _scalar(field))
    return message


def _scalar(field: Any) -> object:
    if field.enum_type is not None:
        return field.enum_type.values[-1].number
    if field.type == FieldDescriptor.TYPE_STRING:
        return "x"
    if field.type == FieldDescriptor.TYPE_BYTES:
        return b"x"
    if field.type == FieldDescriptor.TYPE_BOOL:
        return True
    if field.type in (FieldDescriptor.TYPE_DOUBLE, FieldDescriptor.TYPE_FLOAT):
        return 1.5
    return 7


def test_every_failure_of_the_table_is_read_from_its_detail() -> None:
    table = _failures.by_name()
    assert "virtax.cluster.NodeNameTaken" in table
    read = 0
    for name, failure in sorted(table.items()):
        message_type = _status._message_type(name)
        assert message_type is not None, name
        packed = any_pb2.Any()
        packed.Pack(_filled(message_type()))
        packed.type_url = f"type.googleapis.com/{name}"
        family = next(one for one in CODES if issubclass(failure, one))
        status = _status._status_type()()
        status.code = CODES[family].value[0]  # type: ignore[attr-defined]
        status.message = "said"  # type: ignore[attr-defined]
        status.details.add().ParseFromString(packed.SerializeToString())  # type: ignore[attr-defined]
        error = _status.failure_of(CODES[family], "said", ((_status.DETAILS, status.SerializeToString()),))
        assert type(error.failure) is failure, name
        assert isinstance(error, _failures.FAMILIES[family]), name
        assert str(error) == "said"
        wire = message_type.DESCRIPTOR.fields_by_name
        for field in dataclasses.fields(cast(Any, failure)):
            value = getattr(error.failure, field.name)
            one_of = wire[field.name.removesuffix("_")].containing_oneof
            if one_of is not None and value is None:
                continue
            assert value is not None and value != "" and value != 0, f"{name}.{field.name}"
        read += 1
    assert read == len(table) >= 138


def test_a_failure_is_shown_as_the_api_said_it_and_printed_whole() -> None:
    error = _status.failure_of(grpc.StatusCode.NOT_FOUND, "no such disk", None)
    assert isinstance(error, virtax.Missing)
    assert isinstance(error.failure, virtax.Unrecognized)
    assert str(error) == "no such disk"
    assert repr(error) == "Missing(Unrecognized(name=None, fields={}), reason='no such disk')"
