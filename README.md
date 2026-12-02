# virtax

virtax runs virtual machines on a cluster of your own servers. Each machine is a KVM virtual machine with its own kernel. It can start from an OCI image, much like a container, or boot a whole system through firmware. You make machines and everything around them through one API, with the `vx` command line, the web console or the TypeScript SDK.

A machine's disks and memory live in a storage pool that every server in the cluster reaches. So a machine is not tied to the server it runs on. You can take a point of a running machine, its memory and disks at one instant, and start new machines from it on any server. You can hibernate a machine and wake it elsewhere, or move it to another server while it runs.

virtax is a few programs that you run on your servers, and shared block storage for the pool, such as NVMe over TCP volumes that every server reaches. It needs no container runtime, no database and no load balancer of its own.

## The parts

**Control nodes** hold the cluster's state and serve the API. They agree on every change before anything acts on it. With three or five of them the cluster keeps working while one is down.

**Workers** run the machines. Each worker has a virtual machine monitor per machine, a storage server that serves the machines' disks from the pool, and a network that gives every machine its addresses.

**Ingress nodes** are where the outside reaches the cluster. They hold the public addresses, and they send what arrives to the right machine: public ports, SSH gateways, and hosts reached by a name in DNS, with certificates the cluster gets and renews.

**The console** is a web page served beside every control node. You sign in with your organization's identity provider and see and change everything the API offers.

**`vx`** is the command line. Every command maps to one operation of the API.

**The SDKs** are a TypeScript library (`@virtax/sdk`) and a Rust crate (`virtax-sdk`), for programs that make and manage machines.

## What you make

A **network** is a set of machines that reach each other. A machine joins a network through a net, which gets an address that no other net in the cluster has. Machines on different networks do not reach each other. What a machine sends to the outside leaves through the worker it runs on.

A **disk** is storage that exists on its own. You make it empty, from an OCI image, from a raw disk image at a URL, or as a copy of another disk. A copy takes no time and no space up front, however large the disk is. Disks outlive the machines that use them.

A **machine** is made from a boot disk, a size (processors and memory) and devices: more disks, mounted where you say, and nets. An `oci` machine runs a command from its image, with variables and secrets. An `efi` machine boots whatever system its disk holds. You can start, stop, pause, resume, hibernate and wake a machine, resize it, and plug in and unplug disks and nets while it runs.

A **point** is a machine at one instant: its memory, its processors and its devices, and what each of its disks held. Taking one holds the machine still for a moment and copies nothing. A new machine started from a point carries on where the first one was, with its programs running.

## An example

You sign in once. `vx login` shows a code, and you approve it in the console:

```text
$ vx login --api api.example.com
```

Make a network, and a disk from an image. The command answers at once, and the disk is ready when the image has been fetched and turned into a block device:

```text
$ vx network create --name web
  ID: net_7c1e5a90b2d44f0e8a31
Name: web

$ vx disk from-image docker.io/library/busybox:1.37 --name web-boot
   ID: dsk_0b9f37c2e15a4d6b9e70
 Name: web-boot
 Size: 0 B
State: making

$ vx disk wait dsk_0b9f37c2e15a4d6b9e70
The disk dsk_0b9f37c2e15a4d6b9e70 is ready.
```

Start a machine from the disk, with two processors, 2 GiB of memory and a net on the network. The words after `--` are the command it runs, in place of the image's:

```text
$ vx machine create dsk_0b9f37c2e15a4d6b9e70 --name web-1 --cpus 2 --memory 2G \
    --net eth0=net_7c1e5a90b2d44f0e8a31 -- httpd -f -p 8080
        ID: mch_4e2d81f6a09c4b37d512
      Name: web-1
      Kind: oci
     Phase: stopped → running
    Worker: worker-2
Processors: 2 of at most 2
    Memory: 2 GiB of at most 2 GiB
   Devices: boot  block  dsk_0b9f37c2e15a4d6b9e70
            eth0  net  net_7c1e5a90b2d44f0e8a31  10.232.0.2  out: everything
   Command: httpd -f -p 8080
 Variables: PATH=/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin
```

The answer comes as soon as the cluster has placed the machine. A moment later its worker has booted it and the command runs, and `vx machine get` shows `Phase: running`. Init gives the machine its name as its host name:

```text
$ vx machine exec mch_4e2d81f6a09c4b37d512 -- hostname
web-1
```

Take a point of it while it runs. The machine is held still for an instant and runs on. The point is ready once its memory and disks are in the pool:

```text
$ vx machine capture mch_4e2d81f6a09c4b37d512 --name web-1-ready
        ID: pnt_a83c0e6d27f14b59c6e2
      Name: web-1-ready
   Machine: mch_4e2d81f6a09c4b37d512
     Ready: no
      Kind: oci
Processors: 2
    Memory: 2 GiB
     Disks: boot  dsk_5d10fa7c93e24c08b1a6

$ vx point wait pnt_a83c0e6d27f14b59c6e2
The point pnt_a83c0e6d27f14b59c6e2 is ready.
```

A machine started from the point needs a boot disk of its own, a copy of the point's. It carries on where `web-1` was, with `httpd` already running, on whichever worker has room:

```text
$ vx disk copy dsk_5d10fa7c93e24c08b1a6 --name web-2-boot
       ID: dsk_e7b2c4198a3f4d60b5c9
     Name: web-2-boot
     Size: 10 GiB
    State: ready
    Image: docker.io/library/busybox:1.37
  Command: sh
Variables: PATH

$ vx machine create dsk_e7b2c4198a3f4d60b5c9 --point pnt_a83c0e6d27f14b59c6e2 --name web-2 \
    --net eth0=net_7c1e5a90b2d44f0e8a31
```

`web-2` gets an address of its own on the network. [Points](docs/points.md) says what else a machine from a point keeps and what changes.

## The programs

| Program | Where it runs | Directory |
|---|---|---|
| `virtax-control` | every control node | `control/` |
| `virtax-console` | beside every control node | `console/` |
| `virtax-worker` | every worker, with `virtax-storage` and one `virtax-vmm` per machine | `worker/` |
| `virtax-ingress` | every ingress node | `ingress/` |
| `virtax-init` | inside every oci machine, on virtax's own kernel | `guest/` |
| `vx` | your computer | `cli/` |
| `@virtax/sdk` | your programs | `sdk/typescript/` |
| `virtax-sdk` | your Rust programs | `sdk/rust/` |

Every node runs Linux on x86-64, and workers need KVM. To build everything from this repository on Ubuntu 24.04, run `./setup` once to install what the build needs, then `./check`, which builds every program and runs its tests.

## More

The pages in [docs](docs/) explain each part in more detail:

- [How the parts fit together](docs/overview.md)
- [Machines](docs/machines.md)
- [Disks](docs/disks.md)
- [Networks](docs/networks.md)
- [Points, hibernation and moving](docs/points.md)
- [Reaching machines from the outside](docs/reaching-machines.md)
- [The cluster](docs/cluster.md)
- [vx and the SDK](docs/vx-and-sdk.md)
