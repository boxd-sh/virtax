# virtax

The TypeScript SDK of virtax's control API. Every call returns a promise, every stream is an async iterable, and
the types say every answer and every failure the API has. One SDK call is one call of the control API, except for the
few conveniences that say what they call.

## Installing

```sh
npm install virtax
```

or `bun add virtax`. It runs on Node 22 or later and on Bun.

## A five-minute tour

Connect with the API and the key vx reads, `VIRTAX_API` and `VIRTAX_API_KEY`, make a disk from an image and a machine
that boots from it, wait until the machine runs, and remove it again.

```ts
import { GiB, VirtaxError, connect } from "virtax";

// VIRTAX_API: a bare name or address is the cluster's own API; https:// and a name is the API as the outside
// reaches it. connect({ endpoint, apiKey }) gives either in the program instead.
const client = await connect();

const network = await client.network.create({ name: "tour" });

// image.oci makes a disk from the image and answers once the disk is ready.
const from = await client.image.oci("docker.io/library/nginx:1.29", { name: "tour" });

const machine = await client.machine.create({
  name: "tour",
  cpus: 1,
  memory: GiB(1),
  from,
  devices: [client.machine.device.net({ name: "main", network })],
});
const running = await client.machine.until(machine, "running");
console.log(`${running.id} runs on ${running.on}`);

try {
  await client.machine.stop(machine, { force: true, wait: true });
  await client.machine.remove(machine, { disks: "boot" });
  await client.network.remove(network);
} catch (error) {
  // Every failure is a VirtaxError: one of six classes, with the API's own failure and its fields.
  if (error instanceof VirtaxError && error.failure.code === "wrong-phase") console.error(error.message);
  else throw error;
} finally {
  await client.close();
}
```

## Testing

`virtax/testing` is a fake control plane that answers at the wire, for a program's own tests:

```ts
import { control } from "virtax/testing";
const cluster = await control(); // while it runs, every client in the process reaches it; cluster.close() ends it
```

## More

- The reference: https://docs.virtax.dev/reference/typescript-sdk
- The source, and the examples in `sdk/typescript/examples`: https://github.com/boxd-sh/virtax
