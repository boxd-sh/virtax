# virtax

The TypeScript SDK for Virtax, a virtualization platform for fast microVMs.

[![npm](https://img.shields.io/npm/v/virtax)](https://www.npmjs.com/package/virtax)
[![docs](https://img.shields.io/badge/docs-docs.virtax.dev-blue)](https://docs.virtax.dev/reference/typescript-sdk)
[![license](https://img.shields.io/badge/license-Apache--2.0-blue)](https://github.com/boxd-sh/virtax/blob/main/sdk/typescript/LICENSE)

[Docs](https://docs.virtax.dev) · [Website](https://virtax.dev) · [Repository](https://github.com/boxd-sh/virtax)

## Install

```sh
npm install virtax
```

or `bun add virtax`. It needs Node 22 or later, or Bun.

## Quick start

```ts
import { connect, type OciMachine } from "virtax";

// VIRTAX_API names the cluster's API and VIRTAX_API_KEY proves who calls, as vx reads them.
const client = await connect();

// A disk from an image: it answers once the disk is ready.
const image = await client.image.oci("docker.io/library/nginx:1.29");

// A machine that boots from it, waited for until it runs: anything else, such as a start called off, ends here.
const arrival = await client.machine.create({ name: "quick-start", from: image }, { wait: true });
if (!("arrived" in arrival)) throw new Error(`the machine did not start: ${JSON.stringify(arrival)}`);
const machine = arrival.arrived as OciMachine;

// Run a command inside it.
const ran = await client.machine.exec(machine, ["uname", "-a"]);
console.log(new TextDecoder().decode(ran.output));

// Stop it, and once it has stopped remove it with its boot disk.
const stopped = await client.machine.stop(machine, { force: true, wait: true });
if (!("arrived" in stopped)) throw new Error(`the machine did not stop: ${JSON.stringify(stopped)}`);
await client.machine.remove(machine, { disks: "boot" });
await client.close();
```

## What you can do

- [Machines](https://docs.virtax.dev/concepts/machines), [disks](https://docs.virtax.dev/concepts/disks), [networks](https://docs.virtax.dev/concepts/networks) and [points](https://docs.virtax.dev/concepts/points)
- Run commands, open shells, reach ports and read files inside a machine
- [Hibernate and wake](https://docs.virtax.dev/build/hibernate) a machine
- [Move a running machine](https://docs.virtax.dev/build/move) to another worker
- Capture a point and [start machines from it](https://docs.virtax.dev/build/fork)
- [Public ports and hosts](https://docs.virtax.dev/concepts/reaching-machines)
- `virtax/testing`, a fake control plane that answers at the wire, for your program's own tests

## How it maps to the API

One SDK call is one call of the control API, except for a few conveniences, such as waiting until a machine runs,
which say what they call. Every failure is a `VirtaxError` of one of six classes that carries the API's own failure
and its fields, so a program matches on what it can act on. The [reference](https://docs.virtax.dev/reference/typescript-sdk)
has every call.

## License

Apache-2.0
