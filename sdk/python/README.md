# virtax

The Python SDK for Virtax, a virtualization platform for fast microVMs.

[![PyPI](https://img.shields.io/pypi/v/virtax)](https://pypi.org/project/virtax/)
[![docs](https://img.shields.io/badge/docs-docs.virtax.dev-blue)](https://docs.virtax.dev/reference/python-sdk)
[![license](https://img.shields.io/badge/license-Apache--2.0-blue)](https://github.com/boxd-sh/virtax/blob/main/sdk/python/LICENSE)

[Docs](https://docs.virtax.dev) · [Website](https://virtax.dev) · [Repository](https://github.com/boxd-sh/virtax)

## Install

```sh
pip install virtax
```

or `uv add virtax`. It needs Python 3.10 or later.

## Quick start

```python
import virtax

# VIRTAX_API names the cluster's API and VIRTAX_API_KEY proves who calls, as vx reads them.
with virtax.Client() as client:
    # A boot disk from an image, made and waited for in one call.
    image = client.image.oci("docker.io/library/nginx:1.29")

    # A machine that boots from it, waited for until it runs: anything else, such as a start called off, ends here.
    arrival = client.machine.create(image, name="quick-start", wait=True)
    if not isinstance(arrival, virtax.Arrived):
        raise SystemExit(f"the machine did not start: {arrival}")
    machine = arrival.machine

    # Run a command inside it, send it nothing, and print what it writes.
    with client.inside.exec(machine, ["uname", "-a"]) as command:
        command.end()
        for written in command:
            match written:
                case virtax.Output(bytes=data):
                    print(data.decode(), end="")
                case virtax.Exited(code=code):
                    print(f"exited {code}")

    # Stop it, and once it has stopped remove it with its boot disk.
    stopped = client.machine.stop(machine, force=True, wait=True)
    if not isinstance(stopped, virtax.Arrived):
        raise SystemExit(f"the machine did not stop: {stopped}")
    client.machine.remove(machine, disks="boot")
```

## For asyncio

Every call is in `virtax.AsyncClient` too, under the same name: there it is awaited, and a stream is read with
`async for`.

```python
import asyncio

import virtax


async def main() -> None:
    async with virtax.AsyncClient() as client:
        disks = await client.disk.list(labels={"team": "infra"})
        print(len(disks), "disks")


asyncio.run(main())
```

## Failures

Every failure is an exception of one of six classes, `virtax.Invalid`, `Forbidden`, `Missing`, `Conflict`,
`Exhausted` and `Unavailable`, each a `virtax.VirtaxError`. It carries the API's own failure with its fields, so a
program matches on what it can act on:

```python
import virtax

with virtax.Client() as client:
    try:
        client.disk.get("dsk_0000000000000000")
    except virtax.Missing as error:
        match error.failure:
            case virtax.NoSuchDisk(disk=disk):
                print(f"{disk} is gone: {error}")
```

## How it maps to the API

One call is one call of the control API, `client.<service>.<operation>` in the API's own names, except for a few
conveniences, such as waiting until a machine runs, which say what they call. Sizes are ints of bytes (`virtax.GiB`
and `virtax.MiB` help), lengths of time are `datetime.timedelta`s, and a number the API's field cannot carry as given
is refused before anything is sent. A wait, such as `wait=True`, `ready` or `until`, has no limit of its own: a
`timeout` gives it up with Python's own `TimeoutError` once that time has passed since the call was made, and only
the wait ends, what was asked goes on. One timeout bounds the whole of a call that makes several things, and one
given to a call that is not waited on is refused. It is typed throughout. The [reference](https://docs.virtax.dev/reference/python-sdk)
has every call.

## License

Apache-2.0
