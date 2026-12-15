# virtax

The Rust SDK of virtax's control API. Every call is a future on tokio, every stream is a `Stream`, and nothing
blocks the thread it runs on. One SDK call is one call of the control API, except for the few conveniences marked
as such, which say what they call.

## Installing

Add the release bucket's static Cargo sparse registry to `.cargo/config.toml`:

```toml
[registries.virtax]
index = "sparse+https://storage.googleapis.com/virtax-releases/cargo/"
```

Then add `virtax` to `Cargo.toml`:

```toml
[dependencies]
virtax = { version = "0.1", registry = "virtax" }
```

## A five-minute tour

Connect with the API and the key vx reads, `VIRTAX_API` and `VIRTAX_API_KEY`, make a disk from an image and a machine that boots from it, wait until
the machine runs, and remove it again.

```rust,no_run
use virtax::{Arrival, Bytes, Client, Net, Size};

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    // VIRTAX_API: a bare name or address is the cluster's own API, whose control nodes are followed to the leader;
    // https:// and a name is the API as the outside reaches it. Client::builder().api(…) or .proof(…) gives either
    // in the program instead.
    let client = Client::from_env().await?;

    let network = client.networks().create().name("tour").await?;

    // A disk is made in the background; wait() makes it and answers once it is ready.
    let boot = client.disks().from_image("docker.io/library/nginx:1.29").name("tour").wait().await?;

    // Required things are arguments, optional ones are methods; awaiting the builder sends it.
    // wait() makes the machine, then waits until it runs.
    let arrival = client
        .machines()
        .create_oci(&boot.id, Size::new(1, Bytes::gib(1)))
        .name("tour")
        .net(Net::new("main", &network.id))
        .wait()
        .await?;
    let machine = match arrival {
        Arrival::Arrived(machine) => machine,
        Arrival::CalledOff { why, .. } => return Err(format!("the start was called off: {why}").into()),
        Arrival::Overtaken(machine) => return Err(format!("someone wanted it {} meanwhile", machine.wanted).into()),
    };
    println!("{} runs on {:?}", machine.id, machine.on);

    // Every failure is one of six classes with the API's own failure inside: match what you can act on.
    client.machine(&machine.id).stop().force().wait().await?;
    client.machine(&machine.id).remove().await?;
    client.disk(&boot.id).remove().await?;
    client.network(&network.id).remove().await?;
    Ok(())
}
```

## What is where

- [`Client`] connects, with an API key or a person's session token ([`Proof`]). An [`Api`] is `https://` and a name, the
  API as the outside reaches it on port 443, or a name in DNS or a control node's IP address, the cluster's own API on
  port 7400.
- One accessor per service, in the plural, makes and finds things: [`Client::machines`], [`Client::disks`],
  [`Client::networks`], [`Client::points`], [`Client::ranges`], [`Client::ports`], [`Client::gateways`],
  [`Client::hosts`], [`Client::zones`], [`Client::issuers`], [`Client::certificates`], [`Client::secrets`],
  [`Client::registry_credentials`], [`Client::guest_services`] and [`Client::host_services`]. One thing is a handle,
  in the singular, with a method for each operation on it: [`Client::machine`], [`Client::disk`],
  [`Client::network`], [`Client::point`], [`Client::port`], [`Client::gateway`], [`Client::host`], [`Client::zone`],
  [`Client::certificate`], [`Client::store`] and [`Client::registry_credential`].
- The files inside an oci machine are [`MachineHandle::fs`]: read, write, stat, list, mkdir, remove, rename and
  realpath, as the machine's user or as [`Fs::user`] names one. Paths are bytes, so any name works. A read and a list
  are streams, and a write takes one.
- Inside a running oci machine: [`MachineHandle::exec`] runs a command, [`MachineHandle::tunnel`] reaches a port or a
  socket, [`MachineHandle::logs`] reads its command's lines and [`MachineHandle::call`] calls one of its guest
  services. Each takes a stream of what goes in, where something does, and answers a stream of what comes back.
- [`MachineHandle::moving`] follows a machine's move step by step ([`MoveProgress`]), as the worker it leaves tells it.
- [`MachineHandle::console`] is a running machine's serial port: it takes a stream of what is typed and answers a
  stream of what the machine writes.
  [`Client::version`] says which build the cluster runs and which rules it applies changes by; [`Client::nodes`],
  [`Client::node`], [`Client::join`], [`Client::pool`], [`Client::totals`] and [`Client::leadership`] are the rest of
  the cluster's own calls. [`Client::access`] signs a person in (at a browser, or by pairing a program) and keeps
  their API keys: a key's record is a [`Key`], its secret an [`ApiKey`].
- Ids are their own types ([`MachineId`], [`DiskId`], …) that parse from and print as the cluster's own ids. Every
  choice of the API is an enum ([`Phase`], [`Kind`], [`WhenItEnds`], …), written in kebab-case by `Display` and
  `FromStr`.
- Every failure is an [`Error`]: [`Error::Invalid`], [`Error::Missing`], [`Error::Conflict`], [`Error::Exhausted`],
  [`Error::Forbidden`] and [`Error::Unavailable`] carry the API's own failure with its fields, and
  [`Error::Transport`] says the API gave no answer. A change of leader is waited out for up to ten seconds before a
  call fails with [`Unavailable::NoLeader`].

## Conveniences

These are beyond the control API's own operations. Each says what it calls:

- `wait()` on a call that makes a disk: it makes the disk, then asks the API's own `ready`, two calls.
- `wait()` on [`Capture`]: it takes the point, then asks the API's own `ready`, two calls; a point that could not be
  kept comes back failed, with why.
- `wait()` on a call that starts, stops, pauses, resumes, hibernates, wakes, moves or makes a machine: it follows the
  cluster's events from before the call and reads the machine until it is there, and ends with an [`Arrival`]. It
  has no time limit of its own; dropping it gives up the wait, never what was asked.
- [`Drain::wait`]: a worker asked to drain, once it is drained, following the cluster's events about it.
- [`MachineHandle::watch`]: the machine each time something of it changes, until it is removed.
- [`MachineHandle::until`]: the machine once it is in a phase, without asking anything of it; it follows the cluster's
  events and reads the machine, and a machine removed meanwhile ends it with `NoSuchMachine`.
- [`Size::default`]: 1 processor and 1 GiB of memory, as `vx machine create` gives a machine; set either with
  [`Size::cpus`] or [`Size::memory`] and the other keeps its default.
- A boot disk made and waited for in one call: `wait()` on [`Disks::from_image`] and [`Disks::from_url`], and
  [`PointHandle::boot_disk`], which waits for the point, copies its boot disk and waits for the copy.
- Changes by how much: [`MachineHandle::add_cpus`], [`MachineHandle::add_memory`], [`MachineHandle::set_env`],
  [`MachineHandle::add_service`], [`MachineHandle::remove_service`], [`MachineHandle::add_block`] and
  [`MachineHandle::add_net`]. Each reads the machine and then asks for the result, so two callers changing the same
  machine at once can undo one another; each names the plain call to use where that matters.

## Good to know

- Wherever a call takes the id of a thing, to change it, read it or narrow a list by it, it takes the thing too:
  `client.machine(&machine)` is `client.machine(&machine.id)`.
- Every disk is made in the background, an empty one from `disks().create(…)` too: wait for it with
  `client.disk(&id).ready()` before a machine has it, or the call fails with `Conflict::NotReady`.
- A `main` that returns `Result<(), Box<dyn Error>>` prints a failure with `Debug`, which is the whole failure for
  someone looking for a fault. To show a person the API's sentence, print it with `Display`: `eprintln!("{error}")`.

## Features

- `serde`: every answer and failure serialises as the API's own JSON, the same as vx's `--json` prints and the
  API's JSON endpoints give.
- `tool`: for a tool that talks to a person, such as vx: whether calls are waiting for a leader just now, and a
  connection that trusts a private certificate authority.

## Examples

The crate's `examples/` has programs that run against a cluster with only `VIRTAX_API` and `VIRTAX_API_KEY` set:
`fresh_machine`, `fork`, `hibernate`, `operate` (grow a machine, plug a disk in and out, and move it), `ingress` (a
public port and a host) and `ids`. From a checkout of the virtax repository:

```sh
VIRTAX_API=https://api.example.com VIRTAX_API_KEY=… cargo run -p virtax --example fresh_machine
```
