# vx and the SDK

Both talk to the cluster's API. Anything you can do with one you can do with the other, and with the console.

## Signing in

`vx login` signs you in through the console. It shows a code and an address, you open the address, sign in and approve the code, and `vx` keeps the session:

```text
$ vx login --api api.example.com
$ vx whoami
 Email: ada@example.com
  Name: Ada
Person: person-1
   API: api.example.com
  With: a session
```

Programs use an API key instead. You make one while signed in, and the secret is shown once:

```text
$ vx key create --name ci
```

`vx` reads the key from `VIRTAX_API_KEY` and the API's address from `VIRTAX_API` when they are set.

## vx

Commands are grouped by the thing they act on: `vx machine`, `vx disk`, `vx network`, `vx point`, `vx port`, `vx gateway`, `vx host`, `vx zone`, `vx certificate`, `vx secret`, `vx node`, `vx cluster`. `vx --help` lists them, and `--help` after any group or command says what it takes.

Things are named by their ids, which say what they are: `mch_` for a machine, `dsk_` for a disk, `net_` for a network, `pnt_` for a point, and so on. Names, labels and tags are yours to find things by, and any number of things can have the same name. Every list can be narrowed by them:

```text
$ vx machine list --label team=payments --tag production
$ vx machine list --network net_7c1e5a90b2d44f0e8a31
```

`--json` on any command prints the answer as JSON for scripts. A command that fails prints the reason on standard error and exits with a code that says what kind of failure it was:

| Code | Meaning |
|---|---|
| 2 | the request is wrong, such as asking to make a disk smaller, or a word `vx` cannot read |
| 3 | something it names does not exist |
| 4 | it cannot be done in the state things are in, such as starting a machine that runs |
| 5 | there is no room, such as no worker with room for a machine |
| 6 | the caller may not do it |
| 7 | the cluster cannot answer now, such as while it elects a leader |

`vx completion bash`, `zsh` or `fish` prints a script that teaches your shell to complete `vx`'s commands and flags.

## The TypeScript SDK

The SDK is the package `@virtax/sdk`. Add the release bucket's static npm registry to your project's `.npmrc`:

```ini
@virtax:registry=https://storage.googleapis.com/virtax-releases/npm/
```

and install `@virtax/sdk` with `bun add @virtax/sdk` or `npm install @virtax/sdk`. You can also build a tarball directly from this repository with `npm pack` in `sdk/typescript`.

This program makes a machine from an image, runs a command in it, and starts a second machine from a point of the first:

```typescript
import { GiB, connect } from "@virtax/sdk";

const client = await connect({ endpoint: "api.example.com", apiKey: process.env.VIRTAX_API_KEY });
const { device } = client.machine;

const network = await client.network.create({ name: "web" });

const first = await client.machine.create({
  name: "web-1",
  cpus: 2,
  memory: GiB(2),
  from: await client.image.oci("docker.io/library/busybox:1.37"),
  args: ["httpd", "-f", "-p", "8080"],
  devices: [device.net({ name: "eth0", network })],
});

for await (const now of client.machine.watch(first)) {
  if (now.phase === "running") break;
}

const { output } = await client.machine.exec(first, ["hostname"]);
console.log(new TextDecoder().decode(output)); // web-1

const point = await client.machine.capture(first, { name: "web-1-ready" });

const second = await client.machine.create({
  name: "web-2",
  from: await client.image.point(point),
  devices: [device.net({ name: "eth0", network })],
});
```

`client.image.oci` makes the disk and waits until it is ready. `client.image.point` copies the point's boot disk for the new machine unless you give one. Failures are thrown as errors that carry the same kinds as the table above, with the reason and the fields that go with it.

The package also has a fake control API for tests, as `@virtax/sdk/testing`, which answers in memory the way a cluster would.

## The Rust SDK

The Rust SDK is the crate `virtax-sdk` (imported as `virtax`), hosted as a static Cargo sparse registry in the same release bucket. Add the registry to `.cargo/config.toml`:

```toml
[registries.virtax]
index = "sparse+https://storage.googleapis.com/virtax-releases/cargo/"
```

and add `virtax-sdk` to `Cargo.toml`:

```toml
[dependencies]
virtax-sdk = { version = "0.1", registry = "virtax" }
```

See [sdk/rust/README.md](../sdk/rust/README.md) for a walkthrough and examples.
