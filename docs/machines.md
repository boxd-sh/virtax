# Machines

A machine is a virtual machine with its own kernel, running on one of the cluster's workers. It is made from a boot disk, a size and a list of devices. It keeps its id and the addresses of its nets for as long as it exists, whichever worker it runs on.

## Two kinds

An `oci` machine starts from a disk made from an OCI image. virtax boots its own kernel and its own init, and init runs a command much like a container runtime would: the image's entrypoint and arguments, or the ones you give, with the image's variables and working directory. It can be given variables, secrets and guest services, and you can reach inside it with `exec`, `fs`, `logs`, `tunnel` and an SSH gateway.

An `efi` machine boots through firmware from a disk that brings its own system, such as a cloud image downloaded with `vx disk from-url`. Nothing of virtax runs inside it. It has no command and no variables, and the only ways in are its serial port (`vx machine console`) and its nets.

```text
$ vx disk from-url https://example.com/images/debian-12.raw --name debian
$ vx machine create dsk_31f0c6b2a8e94d17b5a3 --kind efi --name vm-1 --memory 4G \
    --net eth0=net_7c1e5a90b2d44f0e8a31
```

## Size

A machine has a number of processors and an amount of memory, 1 and 1 GiB unless you say. It can also have a most: how far it can be grown while it runs. Without one, the most is what it starts with, and it can only be made smaller and back.

```text
$ vx machine create dsk_0b9f37c2e15a4d6b9e70 --name api-1 --cpus 2 --memory 2G \
    --most-cpus 8 --most-memory 16G
$ vx machine resize mch_9a1c3e57d2b04f68a0e4 --cpus 6 --memory 12G
The machine mch_9a1c3e57d2b04f68a0e4 has 6 processors and 12 GiB of memory.
```

Processors come and go at once. Memory is added and taken back in steps of 128 MiB from what the machine started with, and the most is rounded down to whole steps. Giving back memory is a request: what the guest cannot free stays.

## Devices

Every device has a name. Disks are blocks, and the block named `boot` is the disk the machine starts from. A block's name is the disk's serial number inside the machine, which is how init and any system inside find it. In an oci machine init mounts a block where you say:

```text
$ vx machine create dsk_0b9f37c2e15a4d6b9e70 --name db-1 --block data=dsk_c40e9b1d7f2a4e85b6d1:/var/lib/data \
    --net eth0=net_7c1e5a90b2d44f0e8a31
```

Nets join the machine to networks. Each net gets an address on its network, and you can give one yourself: `--net eth0=net_7c1e5a90b2d44f0e8a31:10.64.0.40`. [Networks](networks.md) covers what a net can reach.

Disks and nets can be plugged in and unplugged while the machine runs. A disk plugged into an oci machine is mounted where you say, and a disk that grows shows its new size inside without a restart:

```text
$ vx machine plug mch_4e2d81f6a09c4b37d512 block logs dsk_8e5a07c3b19d4f26a7e8 --mount /var/log/app
The machine mch_4e2d81f6a09c4b37d512 has boot, eth0, logs.
$ vx machine unplug mch_4e2d81f6a09c4b37d512 logs
The machine mch_4e2d81f6a09c4b37d512 has boot, eth0.
```

Before a disk is taken away, init writes out what is cached for it and unmounts it. A disk that a program inside still uses is made read-only and let go of. If init cannot let go of it at all, the disk stays plugged in, and `vx machine get` says why on a `Waiting for` line until it can.

## Phases

A machine is `running`, `paused`, `hibernated` or `stopped`. That is the machine's phase, not its command's: `running` says the machine runs, not that its command is well. When an oci machine's command ends, the machine stops, unless `--when-it-ends` says to start the command again in the same machine; then a command that keeps failing leaves the machine `running`, and only what the command writes (`vx machine logs`) says how it goes. `vx machine get` shows how the command last ended once the machine has stopped by itself.

| Command | From | What happens |
|---|---|---|
| `vx machine stop` | running, paused, hibernated | It loses its memory and keeps its disks. A running machine is asked to shut down first and is ended after 10 seconds, or `--grace`; `--force` ends it at once. |
| `vx machine start` | stopped | It boots again from its boot disk, on whichever worker has room. |
| `vx machine pause` | running | Its processors stop. Its memory stays where it is, on its worker. |
| `vx machine resume` | paused | It runs on. |
| `vx machine hibernate` | running, paused | Its memory is put in the pool and it stops using a worker. |
| `vx machine wake` | hibernated | It carries on where it left off, on whichever worker has room. |
| `vx machine move` | running, paused | It goes on running on another worker: see [Moving a running machine](points.md#moving-a-running-machine). |
| `vx machine remove` | stopped, hibernated | It is gone. Its disks stay, and `vx` names them, unless `--disks boot` removes its boot disk after it, or `--disks all` every disk it had. |

A pause lasts until you resume. Nothing pauses or hibernates a machine by itself. A hibernated machine wakes by itself only when a connection arrives for one of its hosts made with `--wakes` (see [Hibernating and waking](points.md#hibernating-and-waking)).

Each of these commands answers once the cluster has agreed, and the worker does the work a moment later. With `--wait`, `create`, `start`, `stop`, `pause`, `resume`, `hibernate`, `wake` and `move` answer only once the machine is there, and say what it waits for meanwhile:

```text
$ vx machine start mch_4e2d81f6a09c4b37d512 --wait
The machine mch_4e2d81f6a09c4b37d512 is running.
```

A start, a hibernation or a move that cannot be done is called off. The machine stays as it was, `vx machine get` says why on a `Called off` line, and a command that waits for it fails with `the operation was called off`.

An oci machine is asked to shut down by sending its command the stop signal, `TERM` unless the image or `--stop-signal` names another. An efi machine is asked through its power button. When the command ends on its own, the machine stops, unless you said `--when-it-ends restart` or `restart-on-failure`, in which case init starts the command again in the same machine.

`vx machine wait` waits until a machine is in a phase without asking anything of it, and then shows it as `vx machine get` does. A machine whose command ends by itself is waited for until it has stopped, and its `Ended` line says how the command ended. A machine removed meanwhile ends the wait with `no such machine`; one that nothing brings to the phase is waited for until you press Ctrl-C:

```text
$ vx machine wait mch_4e2d81f6a09c4b37d512 stopped
```

In the SDKs the same wait is `client.machine.until(machine, "stopped")` in TypeScript and `client.machine(&id).until(Phase::Stopped)` in Rust.

## What an oci machine runs

Everything the image says is the default, and you can replace each part: `--command` for the entrypoint (once for each word), the words after `--` for the arguments, `--workdir`, `--user`. Variables come from the image, then from `--env` and `--env-secret`, and `--env-from` takes every secret of a store. `--file PATH=STORE/SECRET` puts a secret in a file, which belongs to root and every user inside can read (mode 0644), and `PATH=STORE/SECRET:MODE` gives it another mode in octal, such as `--file /run/secrets/db=sto_2b7d9e04a1c64f38e5b0/DATABASE_URL:0400`. `vx machine env` changes them later; what is already running keeps what it was started with, and everything started afterwards gets the new ones.

```text
$ vx secret store create --name api --secret DATABASE_URL=database-url.txt
$ vx machine create dsk_0b9f37c2e15a4d6b9e70 --name api-1 --env LOG_LEVEL=info \
    --env-secret DATABASE_URL=sto_2b7d9e04a1c64f38e5b0/DATABASE_URL \
    --net eth0=net_7c1e5a90b2d44f0e8a31 -- /app/server --port 8080
```

A secret's value never comes back out of the API. It reaches the machine when init starts the command.

## Reaching inside

```text
$ vx machine exec mch_4e2d81f6a09c4b37d512 -- df -h /var/log/app
$ vx machine exec mch_4e2d81f6a09c4b37d512 -- sh            # a shell, with a terminal
$ vx machine logs mch_4e2d81f6a09c4b37d512 --tail 20
$ vx machine fs read mch_4e2d81f6a09c4b37d512 /etc/hostname
$ vx machine tunnel mch_4e2d81f6a09c4b37d512 5432 --listen 15432
```

`exec` runs as root unless you give `--user`, with the machine's variables and secrets and any `--env` you add, in `--cwd` if you give one. It has a terminal when `vx`'s own input and output are a terminal, unless you say `--no-terminal`, and `--timeout` kills it when it has not ended in time. Without a terminal the command gets no input unless you give `--input`, which sends it `vx`'s standard input, such as `vx machine exec --input mch_4e2d81f6a09c4b37d512 -- psql < dump.sql`; so a loop in a script that reads its own standard input keeps it. `vx` exits with the command's own exit code. `logs --follow` goes on printing what the command writes.

`fs` reads and writes the machine's files as its command sees them: `read` (to standard output, or `--output` a file here), `write` (from a file here or standard input), `stat`, `list`, `mkdir`, `remove`, `rename` and `realpath`.

`tunnel` connects to a port inside the machine through init, so it works for a machine that has no net at all. Without `--listen` it joins the connection to `vx`'s standard input and output, for use as an SSH `ProxyCommand` and the like. These go through the cluster: you need the API, not an address of the machine.

## Guest services

A guest service is a program whoever runs the cluster has added, which init starts inside the machines that have it. `vx guest-service list` shows what the cluster has. A machine gets services with `--service` and their config with `--config SERVICE=JSON` when it is made, and `vx machine services` changes them later. `vx machine call MACHINE SERVICE METHOD` calls one of a service's operations: what `vx` reads from standard input is the request, and the answer is written to standard output.

## Names, labels and tags

`vx machine update` changes a machine's name, labels and tags; `--no-labels` and `--no-tags` take them all away. Disks, points, networks and the other things each have an `update` of their own that does the same.
