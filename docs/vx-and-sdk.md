# vx and the SDK

Both talk to the cluster's API. Anything you can do with one you can do with the other, and with the console. [Installing](installing.md#vx) says how to install `vx`.

## The API's address

The API is named in one of two ways:

- `https://` and a name, such as `https://api.example.com`: the API as the outside reaches it, through the ingress nodes on port 443. This is the name whoever runs the cluster gave it (`[cluster.api]` in `cluster.toml`).
- A name in DNS that answers with every control node, or one control node's IP address, with no `https://`: the cluster's own API, on port 7400 of the control nodes, reached from inside the cluster's network. Each call is sent to the node that leads.

## Signing in

`vx login` signs you in through the console. It shows a code and an address, you open the address, sign in and approve the code, and `vx` keeps the session in `~/.config/virtax/session.json`:

```text
$ vx login --api https://api.example.com
$ vx whoami
 Email: ada@example.com
  Name: Ada
Person: person-1
   API: https://api.example.com
  With: a session
```

`vx logout` ends the session. Programs use an API key instead. You make one while signed in, and the secret is shown once. `--expires` makes it stop working by itself, such as `--expires 90d`:

```text
$ vx key create --name ci --expires 90d
```

`vx key list` shows your keys, and `vx key revoke` stops one. `vx` reads the key from `VIRTAX_API_KEY` and the API's address from `VIRTAX_API` when they are set; without `VIRTAX_API`, it calls the API it signed in to last.

## vx

Commands are grouped by the thing they act on: `vx machine`, `vx disk`, `vx point`, `vx network`, `vx port`, `vx gateway`, `vx host`, `vx zone`, `vx certificate`, `vx issuer`, `vx range`, `vx secret`, `vx registry-credential`, `vx host-service`, `vx guest-service`, `vx node`, `vx cluster` and `vx key`. `vx --help` lists them, and `--help` after any group or command says what it takes. `vx version` says which release `vx` is and the commit it was built from.

Things are named by their ids, which say what they are: `mch_` for a machine, `dsk_` for a disk, `net_` for a network, `pnt_` for a point, and so on. Names, labels and tags are yours to find things by, and any number of things can have the same name. Every list can be narrowed by them:

```text
$ vx machine list --label team=payments --tag production
$ vx machine list --network net_7c1e5a90b2d44f0e8a31
```

`--json` on any command prints the answer as JSON for scripts. What a command says while it works, such as what it waits for, goes to standard error, so standard output holds only the answer. Commands that start work on a machine answer once the cluster has agreed to it; with `--wait` they answer once it is done (see [Machines](machines.md#phases)).

A command that fails prints the reason on standard error and exits with a code that says what kind of failure it was:

| Code | Meaning |
|---|---|
| 2 | the request is wrong, such as asking to make a disk smaller, or a word `vx` cannot read |
| 3 | something it names does not exist |
| 4 | it cannot be done in the state things are in, such as starting a machine that runs |
| 5 | there is no room, such as no worker with room for a machine |
| 6 | the caller may not do it |
| 7 | the cluster cannot answer now, such as while it elects a leader |

A command you interrupt with Ctrl-C exits with 130. `vx machine exec` exits with the code of the command it ran.

`vx completion bash`, `zsh` or `fish` prints a script that teaches your shell to complete `vx`'s commands, flags and the ids of things. Have the shell read it each time it starts, such as `source <(vx completion bash)` in `~/.bashrc`, or `vx completion fish | source` for fish.

## Secrets

A secret is kept in a store, and named `STORE/NAME` wherever it is used: in a machine's variables and files, as a registry's password, as a certificate and its key. Its value never comes back out of the API.

```text
$ vx secret store create --name api --env-file api.env
$ vx secret set sto_2b7d9e04a1c64f38e5b0/DATABASE_URL --file database-url.txt
$ vx secret list sto_2b7d9e04a1c64f38e5b0
```

`vx secret set` reads the value from a file or standard input, and `vx secret set-all` makes a store hold exactly the secrets you give. `vx secret get` shows when a secret was set and what refers to it. A secret that something refers to cannot be removed.

## The TypeScript SDK

The SDK is the package `@virtax/sdk`, for Node 22 or later and Bun. Each release publishes it to an npm registry of its own in the release bucket. Add the registry to your project's `.npmrc`:

```ini
@virtax:registry=https://storage.googleapis.com/virtax-releases/npm/
```

and install it with `bun add @virtax/sdk` or `npm install @virtax/sdk`. You can also build a tarball from this repository with `npm pack` in `sdk/typescript`.

This program makes a machine from an image, runs a command in it, and starts a second machine from a point of the first:

```typescript
import { GiB, connect } from "@virtax/sdk";

const client = await connect();
const { device } = client.machine;

const network = await client.network.create({ name: "web" });

const started = await client.machine.create(
  {
    name: "web-1",
    cpus: 2,
    memory: GiB(2),
    from: await client.image.oci("docker.io/library/busybox:1.37"),
    args: ["httpd", "-f", "-p", "8080"],
    devices: [device.net({ name: "eth0", network })],
  },
  { wait: true, signal: AbortSignal.timeout(120_000) },
);
if (!("arrived" in started)) throw new Error("web-1 did not start");
const first = started.arrived;

const { output } = await client.machine.exec(first, ["hostname"]);
console.log(new TextDecoder().decode(output)); // web-1

const point = await client.machine.capture(first, { name: "web-1-ready" });

const second = await client.machine.create({
  name: "web-2",
  from: await client.image.point(point),
  devices: [device.net({ name: "eth0", network })],
});
console.log(second.id);
```

`connect()` reads the API from `VIRTAX_API` and the key from `VIRTAX_API_KEY`, as `vx` does, and fails at once when no API is set; `connect({ endpoint, apiKey })` gives either in the program, and what it gives wins. `endpoint` names the API as [above](#the-apis-address). `client.image.oci` makes the disk and waits until it is ready. `{ wait: true }` makes a call that starts, stops or moves a machine answer once the machine is there, or once what was asked was called off or someone asked for something else of it; it has no time limit of its own, and `signal` gives up the wait, never what was asked. A point is ready once all of it is in the pool, and its disks are copied only from then on: `client.image.point` waits until it is, then copies its boot disk, unless you give one, and waits until the copy is ready. Wherever a call takes the id of a thing, to change it, read it or narrow a list by it, it takes the thing itself too, such as `client.machine.get(first)` or `client.machine.list({ network })`. Failures are thrown as errors that carry the same kinds as the table above, with the reason and the fields that go with it.

The package also has a fake control API for tests, as `@virtax/sdk/testing`, which answers in memory the way a cluster would. While it runs, a client in the same program reaches it whichever form of the endpoint it is given, a bare name or `https://` and a name, so a test can use the endpoint the program is given. Its range for ports, `public`, gives out ports 2000 to 39999 and 61000 to 65535; a port outside them is refused as a cluster refuses it, and its range for hosts is `web`.

## The Rust SDK

The Rust SDK is the crate `virtax-sdk` (imported as `virtax`), published to a Cargo registry of its own in the same release bucket. Add the registry to `.cargo/config.toml`:

```toml
[registries.virtax]
index = "sparse+https://storage.googleapis.com/virtax-releases/cargo/"
```

and add `virtax-sdk` to `Cargo.toml`:

```toml
[dependencies]
virtax-sdk = { version = "0.1", registry = "virtax" }
```

[The crate's README](../sdk/rust/README.md) walks through it, with examples.
