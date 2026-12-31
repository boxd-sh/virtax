# virtax

The Rust SDK for Virtax, a virtualization platform for fast microVMs.

[![crates.io](https://img.shields.io/crates/v/virtax.svg)](https://crates.io/crates/virtax)
[![docs.rs](https://img.shields.io/docsrs/virtax)](https://docs.rs/virtax)
[![Docs](https://img.shields.io/badge/docs-docs.virtax.dev-blue)](https://docs.virtax.dev/reference/rust-sdk)
[![License](https://img.shields.io/badge/license-Apache--2.0-blue.svg)](https://github.com/boxd-sh/virtax/blob/main/sdk/LICENSE)

[Docs](https://docs.virtax.dev) · [Website](https://virtax.dev) · [Repository](https://github.com/boxd-sh/virtax)

## Install

```sh
cargo add virtax
```

It needs Rust 1.100 or later. The quick start below also uses tokio and tokio-stream:
`cargo add tokio -F macros,rt-multi-thread` and `cargo add tokio-stream`.

## Quick start

```rust,no_run
use tokio_stream::StreamExt;
use virtax::{Arrival, Client, Exec, RemoveDisks, Size, Written};

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    // Connect to the API that VIRTAX_API names, with the key in VIRTAX_API_KEY.
    let client = Client::from_env().await?;

    // A disk from an image; wait() answers once it is ready.
    let disk = client.disks().from_image("docker.io/library/nginx:1.29").wait().await?;

    // A machine on it; wait() answers once it runs.
    let Arrival::Arrived(machine) = client.machines().create_oci(&disk.id, Size::default()).wait().await? else {
        return Err("the machine did not start".into());
    };

    // Run a command in it and print what it writes.
    let mut written = client.machine(&machine).exec(Exec::new(["uname", "-a"]), tokio_stream::empty()).await?;
    while let Some(next) = written.next().await {
        if let Written::Output(bytes) = next? {
            print!("{}", String::from_utf8_lossy(&bytes));
        }
    }

    // Stop it, and once it has stopped remove it, and its disk with it.
    match client.machine(&machine).stop().force().wait().await? {
        Arrival::Arrived(_) => {}
        other => return Err(format!("the machine did not stop: {other:?}").into()),
    }
    client.machine(&machine).remove().disks(RemoveDisks::All).await?;
    Ok(())
}
```

## What you can do

- Make and change [machines](https://docs.virtax.dev/concepts/machines), [disks](https://docs.virtax.dev/concepts/disks), [networks](https://docs.virtax.dev/concepts/networks) and [points](https://docs.virtax.dev/concepts/points).
- Run commands and open shells inside a machine, and read and write its files.
- [Hibernate a machine and wake it](https://docs.virtax.dev/build/hibernate).
- [Move a running machine to another worker](https://docs.virtax.dev/build/move).
- Capture a point and [start machines from it](https://docs.virtax.dev/build/fork).
- [Public ports and hosts](https://docs.virtax.dev/concepts/reaching-machines).

## How it maps to the API

One SDK call is one call of the control API, except for a few conveniences, such as `wait()`, which say what they
call. Every call is a future on tokio and nothing blocks the thread it runs on. Every failure is a typed `Error`
that carries the API's own failure with its fields.

## License

Apache-2.0.
