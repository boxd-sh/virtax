# Installing

A release of virtax is published as files in a bucket: `vx` and `virtax-install` for your computer, the server programs and the guest files for the nodes, and the two SDKs. The official releases are at `https://storage.googleapis.com/virtax-releases`. `releases/latest` names the newest version, and `releases/<version>/` holds that version's files with their `SHA256SUMS` and a `manifest.json`.

## vx

```sh
curl -fsSL https://storage.googleapis.com/virtax-releases/install-vx.sh | sh
```

The script downloads `vx` for your system (Linux or macOS), checks it against the release's checksums, and puts it in `~/.local/bin`. It takes these variables:

| Variable | What it does |
|---|---|
| `VIRTAX_VERSION` | install this version, such as `0.1.6`, in place of the newest |
| `VIRTAX_INSTALL_DIR` | install into this directory in place of `~/.local/bin` |
| `VIRTAX_BASE_URL` | download from another bucket |

`vx version` says which release a `vx` is and the commit it was built from. [vx and the SDK](vx-and-sdk.md) says how to sign in, and how to install the SDKs.

## A cluster

`virtax-install` sets up a cluster from your computer over SSH, from one file that describes it, `cluster.toml`. Download it for your computer from the newest release, as `virtax-install-darwin-arm64` or `virtax-install-linux-x86_64`:

```sh
curl -fsSLO https://storage.googleapis.com/virtax-releases/latest/virtax-install-linux-x86_64
chmod +x virtax-install-linux-x86_64
mv virtax-install-linux-x86_64 virtax-install
```

### What the servers need

- Ubuntu 24.04 LTS on x86-64, with systemd. It is the system virtax is built on and runs on, and the one that works today: the server programs are built against its C library (glibc 2.39), so an older system such as Ubuntu 22.04 or Debian 12 cannot run `virtax-worker` or `virtax-ingress`.
- SSH from your computer that needs no password (your `~/.ssh/config`, ssh-agent and `ProxyJump` are used), and `sudo` that needs no password: `ssh <target> 'sudo -n true'` must work.
- Workers also need `/dev/kvm` and a kernel of 6.17 or later. On Ubuntu and Debian, and on every kernel but boxd's own, a worker gets virtax's host module through the release's package of the module's source, built on the worker by DKMS with the compiler that built the kernel, and again by itself for each kernel the worker gets after: `up` adds the kernel's headers and that compiler from the distribution's archive when they are not there, so the worker must reach its archive. A release carries the module built ahead of time only for `6.17.0-boxd+`, the kernel boxd's own workers run (`kernel_releases` in its `manifest.json`, which `virtax-install up` prints). Ubuntu 24.04's first kernel, 6.8, is too old. [The host module](host-module.md) says what the package does, how to install it by hand and what Secure Boot asks.
- Shared block storage for the pool that every worker reaches, such as an NVMe over TCP target. A file on the worker can be the pool only in a cluster of one worker, such as one that tries virtax out (see [file pools](#a-file-pool)).

Before it changes any server, `virtax-install up` checks every one of them over SSH and refuses the whole rollout, naming each server that is not fit and why, in the words the check says on that server:

| On | The check says |
|---|---|
| a system other than Ubuntu or Debian | `unsupported OS: fedora (need ubuntu or debian)` |
| a machine that is not x86-64 | `unsupported architecture: aarch64 (need x86_64)` |
| a worker without KVM | `/dev/kvm is missing on worker host` |
| a worker on a kernel of 6.17 or later the release has no module built for, whose headers or compiler cannot be had | `this host runs kernel 6.18.3-generic, which release <version> has no host module built for, and the module cannot be built here: it lacks the kernel's headers (linux-headers-6.18.3-generic, which apt does not have)` |
| a worker whose distribution's archive does not answer apt | `this host runs kernel 7.0.0-44-generic, which release <version> has no host module built for, and the module cannot be built here: it lacks its distribution's archive, which does not answer apt (http://archive.ubuntu.com/ubuntu: Failed to fetch http://archive.ubuntu.com/ubuntu/pool/main/l/linux/linux-headers-7.0.0-44-generic_7.0.0-44.44_amd64.deb  Unable to connect to archive.ubuntu.com:http:), from which it would get linux-headers-7.0.0-44-generic gcc-15 dkms` |
| a worker below 6.17, Debian 13's among them | `this host runs kernel 6.12.48+deb13-amd64, and the host module needs 6.17 or later` |

The check lets Debian through for control and ingress nodes, but they are not tried there, and Debian 12 cannot run `virtax-ingress`.

### Writing cluster.toml

```sh
./virtax-install init
```

writes a starter `cluster.toml` with every setting explained in comments (`init PATH` writes it elsewhere, and `--force` writes over a file that is there). Fill in your servers. A small cluster looks like this:

```toml
[release]
url = "https://storage.googleapis.com/virtax-releases"
version = "0.1.6"                       # or "latest"

[cluster]
name_servers = ["1.1.1.1", "8.8.8.8"]
# move_still = 0.05                # how long a moving VM is held still for the switch, what a move aims at (default: 0.05)
# move_still_at_most = 1           # the longest a moving VM may be held still before the switch is called off (default: 1)
# raise_after = 3600               # how long every node must have been able to apply newer rules before the leader raises them (default: 3600; 0 = at once)

[[cluster.ranges]]
name = "ports"
use = "ports"
blocks = ["203.0.113.10/32"]
only = [{ from = 10000, to = 65535 }]

[[cluster.ranges]]
name = "hosts"
use = "hosts"
blocks = ["203.0.113.11/32"]

[cluster.api]
hostname = "api.example.com"

[cluster.console]
hostname = "console.example.com"

[[control]]
name = "control-1"
ssh = "ubuntu@192.0.2.10"
at = "192.0.2.10"

[[worker]]
name = "worker-1"
ssh = "ubuntu@192.0.2.20"
at = "192.0.2.20"
outside = "eth0"

[worker.storage]
local = "/var/lib/virtax/storage"

[worker.storage.target]
paths = ["198.51.100.180:4420", "198.51.100.181:4420"]
subsystem = "nqn.2024-08.com.example:virtax-block"
host_nqn = "nqn.2014-08.com.example:worker-1"
host_id = "00000000-0000-4000-8000-000000000001"

[worker.storage.pools.storage-1]
nguid = "00000000-0000-4000-8000-0000000000aa"

[[ingress]]
name = "ingress-1"
ssh = "ubuntu@192.0.2.11"
at = "192.0.2.11"
addresses = ["203.0.113.10", "203.0.113.11"]
dns = { address = "203.0.113.11", name = "ns1.example.com" }
```

- `[release]` says where the nodes download the release from, and which version. Left out, it is the official bucket at `latest`.
- `[cluster]` is the part every node shares. `addresses` is the block machines' nets get their addresses from, `10.64.0.0/10` unless you say; change it only if it clashes with your own network. `name_servers` are the servers machines' lookups go to. `dead_after` (30 seconds), `left_behind` (3600 seconds) and `sessions_last` (30 days) are in seconds. `move_still` (0.05 seconds) and `move_still_at_most` (1 second) say how long a moving machine is held still: what a move aims at, and the longest before its switch is called off and tried again (see [Moving machines](cluster.md#moving-machines)). They may be fractions, must be more than zero, and `move_still` may not be longer than `move_still_at_most`. `raise_after` (3600 seconds) is how long every node must have been able to apply newer rules before the leader raises the cluster's rules to them, zero for at once: until the raise an upgrade can be taken back, every node given the release before again; from the raise on it cannot (see [Builds and rules](cluster.md#builds-and-rules)). A node of a release from before it refuses a configuration that has the key, so `up` refuses to set it with a release that does not say it knows it.
- `[[cluster.ranges]]` are the outside addresses, for public ports and gateways (`use = "ports"`) or for hosts (`use = "hosts"`). Every address of a range must also be in some ingress node's `addresses` and reach that node. When ports share an address with hosts or DNS, `only` keeps them off 53, 80 and 443. A range for ports may also say how its answers leave, `answers = "through-ingress"` unless given or `"from-worker"`, and the largest TCP segment a caller may offer through it, `largest_segment`, 1360 bytes unless given and no less than 536 (see [Public ports](reaching-machines.md#public-ports)). A range for hosts refuses both.
- `[cluster.api]` and `[cluster.console]` give the API and the console a name on the hosts addresses, each with a certificate, optionally limited to some callers with `from`. Point the names at the hosts addresses in DNS.
- `[cluster.sign_in]` names an OpenID Connect provider (`issuer`, `client`, `secret`, `console`, and `admit` with `domains` and `emails`), for the console and `vx login`. Without it, you use the cluster with API keys.
- `[[cluster.issuers]]` are where certificates come from: `kind = "acme"` (with `directory`, `email`, `challenges`, and an `account` for external account binding) or `kind = "ca"`; `default_issuer` names the one used unless a caller says. Without any, `virtax-install` makes a certificate authority of its own named `default`, so that TLS works from the start.
- `[[cluster.host_services]]` and `[[cluster.guest_services]]` add [services](overview.md#inside-an-oci-machine) from OCI images, and `[cluster.telemetry]` sends telemetry to a collector: see [Monitoring](monitoring.md). Every program `virtax-install` starts is given it: `virtax-control`, the `virtax-console` beside it, `virtax-worker` (which sends on its machine monitors' traces and logs), its storage server and `virtax-ingress`. Without it, none of them sends anything.
- `[[control]]` are the control nodes: one, three so that the cluster keeps working while one is down, or five so that it keeps working while two are. `virtax-install` refuses an even number and more than five. `ssh` is how your computer reaches the server, `at` where the other nodes reach it. `listen` and `console_listen` change where the API (port 7400) and the console (port 7480) listen.
- `[[worker]]` are the workers. `outside` is the card with the default route, which machines' traffic to the outside leaves by. `[worker.storage]` names the local directory a worker keeps writes in before they reach the pool, the NVMe over TCP target with every address it serves the pool at (see [a target with several paths](#a-target-with-several-paths)) and this worker's own `host_nqn` and `host_id` (make one with `uuidgen`), and the pool's volumes by their NGUID, or a [file pool](#a-file-pool) (`file` and `size`). A worker takes its share of the pool from the cluster as it needs it. The rest of a worker's settings, such as how far its memory is overcommitted and putting memory away to a file, are in [The cluster](cluster.md#a-workers-settings).
- `[[ingress]]` are the ingress nodes. `addresses` are the outside addresses the server already has, and `dns` the address and name of its DNS server for the cluster's [zones](reaching-machines.md#zones). `virtax-install` does not add addresses to cards.

#### A target with several paths

A target's `paths` lists every address, with its port, that the target can serve the pool at. A worker reaches the target on all of them and finds by itself which serve each volume. Some targets serve a volume from every path at once. Others serve it through one of their nodes at a time and keep the rest ready, and say which path serves it through NVMe asymmetric namespace access (ANA). The worker works a volume only through the paths that serve it, keeps the others to hand, and follows the target when that changes: what it was doing with the volume goes on through the path that serves it now, and what the target had taken through the old one and not made safe is written again. There is nothing to set for it. A target that reports no ANA serves every volume from every path, and the worker uses them all.

A path that only stands ready, and a node of the target that does not have a volume, are not faults, and the worker does not log them as faults: its storage server's log says at `info` what each path is to each volume (`a path of the pool volume`) and when that changes (`a path of the pool volume changed`). While the target says such a change is under way and no path serves a volume, work on the volume waits, for as long as the target says a change may take; past that it fails, as when none of the volume's paths answers.

When the target gains an address, add it to `paths` and run `virtax-install up`, which updates each worker as for any other change.

#### A file pool

A file pool, `[worker.storage.pools.<name>]` with `file` and `size` in place of `nguid`, keeps the pool in a file on the worker's own disk. It is for one worker: the cluster hands every worker room in every pool volume by the volume's name, and reads a machine's disk on whichever worker the machine runs on, but a file is reached only from its own worker. A second worker would read another worker's data under the same name as rubbish, or be handed room in a file it cannot reach. So `virtax-install` refuses a file pool in a `cluster.toml` with more than one worker, whatever the pools are named, and names each one:

```
a file pool is for a cluster of one worker, and cluster.toml has 2 workers with worker 'worker-1' storage.pools.local.file: ...
```

To grow a cluster that started on a file pool, move it to a pool on an NVMe over TCP target first.

### Setting it up

```sh
./virtax-install up cluster.toml --dry-run
./virtax-install up cluster.toml
```

`--dry-run` checks `cluster.toml` and every node's configuration made from it, and touches no server. It does make the cluster's secrets in `.virtax-state/` the first time, as `up` does. Without it, `up`:

1. Makes the cluster's secrets the first time and keeps them in `.virtax-state/`, beside `cluster.toml` (`--state DIR` puts them elsewhere): the key that seals secrets (`kek`), the nodes' shared key (`node-key`), the certificate authority it made (`ca.pem`, `ca-key.pem`) and the API key it makes for itself (`api-key`). Keep this directory private and out of version control.
2. Checks every server over SSH before it changes any, and names every one that is not fit.
3. Installs or updates the control nodes and their consoles, one at a time, and makes an API key named `virtax-install`.
4. Reaches the leading control node through an SSH tunnel, so that control nodes on a private network work.
5. Joins new workers and waits until each one reports. Then it updates each worker that changed, one at a time: it drains it (`--drain-timeout`, 600 seconds unless given), updates it, waits for it to report and undrains it. Then it drains and removes the workers that are no longer in `cluster.toml`.
6. Joins new ingress nodes, updates those that changed, and removes those that are gone.

A node that has not changed is not touched. When it is done, `up` prints where the API and the console are, and where the API key is.

### After setting it up

The API key in `.virtax-state/api-key` works with `vx`:

```sh
export VIRTAX_API_KEY=$(cat .virtax-state/api-key)
export VIRTAX_API=https://api.example.com
vx node list
```

With `[cluster.api]`, the API's outside name is `https://` and that name. Without it, `VIRTAX_API` is a control node's address, which only reaches the API from inside your network. When the cluster uses the certificate authority `virtax-install` made, tell `vx` to trust it with `SSL_CERT_FILE=.virtax-state/ca.pem`.

### Changing and upgrading a cluster

Run `up` again after any change to `cluster.toml`: a new node, a node taken out, another setting, or another `[release] version`. The cluster serves throughout. Its nodes run different builds for as long as the upgrade lasts; [The cluster](cluster.md#builds-and-rules) says how the cluster handles that.

A worker is updated by moving its machines to the other workers first, so a cluster of one worker cannot be upgraded while machines run on it: they have nowhere to go. `up` does not wait out `--drain-timeout` for that. When it comes to a worker that has machines on it and no other worker that is serving, alive and taking machines, it refuses at once, before it changes that worker:

```
worker 'worker-1' cannot be updated: it has 2 machine(s) on it (mch_a, mch_b), and no other worker is serving, alive and taking machines, so its drain could never finish. Stop or hibernate those machines first (vx machine stop, vx machine hibernate), run virtax-install up again, and start or wake them once it is done; or add a worker to cluster.toml for them to move to.
```

Stop or hibernate the machines (a stopped or hibernated machine is on no worker), run `up` again, and start or wake them when it is done. The control nodes `up` updated before it refused stay updated, as in any upgrade still under way. Taking out the last worker that has machines is refused the same way, with `cannot be removed`.

The cluster calls a worker drained as soon as the move of its last machine is agreed, but the worker keeps a machine that moved off it still and whole until the worker it moved to runs it. So before `up` changes a drained worker, it waits until the worker itself holds nothing of any machine: no machine it keeps, no region in its host module and no machine's tap, seen twice five seconds apart. When the release brings another host module for the worker's kernel, it also waits until the loaded module holds nothing that unloading it would lose (pages put away, memory layers, regions), and it swaps the module before any of the worker's programs; a swap that fails puts the worker's programs and module back as they were, and the worker runs on. All of it waits within `--drain-timeout`, counted from the drain. When that runs out, `up` stops and leaves the worker draining and unchanged:

```
timed out after 600s waiting for worker 'worker-1' to drain: the cluster calls it drained, and it still holds machines in held.json: mch_a; worker remains in draining state and unchanged (run 'vx node undrain worker-1' to restore placement)
```

`vx node undrain` lets the worker take machines again, and `up` run again tries once more.

#### From 0.1.9 to 0.1.10

Release 0.1.10 carries the host module built ahead of time only for `6.17.0-boxd+`: a worker on an Ubuntu kernel, which ran the module 0.1.9 built ahead of time, gets it through the package from 0.1.10 on. `up` installs the kernel's headers, the compiler that built the kernel and the package, without what they only recommend, and DKMS builds the module, all before any of the worker's programs is installed; it finds before it changes any host that each of them can be had, and that the worker reaches its distribution's archive. When the module's source is the same in the two releases, the module loaded stays loaded and is not stopped: only the worker's programs are, as in every upgrade, and 0.1.9's module file leaves `/lib/modules/$(uname -r)/extra/` once DKMS's is in place, so that the next boot and every kernel after load DKMS's. When the source differs, the module is swapped as [above](#changing-and-upgrading-a-cluster), on the drained worker. A worker on `6.17.0-boxd+` keeps getting the module the gate ran. Run `up` with 0.1.10's `virtax-install`: an installer older than the one that reads the release's package (`host_module_deb` in `manifest.json`) refuses every worker on a kernel other than `6.17.0-boxd+` on 0.1.10's manifest, in words that name the kernels the release carries a module for.

#### To 0.1.10

Release 0.1.10 applies changes by rules 5 alone: it keeps the cluster's state only in `state.rows`, and has no code for the rules before 5 nor for the whole copy, `state.sqlite`, that releases before 0.1.7 kept the state in. So a cluster comes to 0.1.10 only from rules 5:

- A cluster on 0.1.7, 0.1.8 or 0.1.9 that is on rules 5 (`vx cluster version` says `It applies changes by rules 5.`) goes straight to 0.1.10: set `[release] version = "0.1.10"` and run `up`.
- A cluster on 0.1.6 or older first goes to 0.1.7, 0.1.8 or 0.1.9, as [below](#from-016-to-017), and waits for the raise to rules 5; then to 0.1.10.

`up` with 0.1.10's `virtax-install` asks the running cluster which rules it agreed before it changes any host, and refuses a release that cannot apply them (`the release's build cannot apply the rules the cluster has agreed to`), saying which rules the release applies, which the cluster agreed and what to go through first. When the cluster's rules cannot be asked, because control is down or the installer's state holds no API key, `up` refuses 0.1.10 too, per control node (`the cluster's rules cannot be asked of it; bring control up on its current release first`): it never takes a cluster's rules for granted.

A node of 0.1.10 whose keep holds only `state.sqlite`, a node that never ran a release of rules 5, does not start: it changes nothing in its keep and says that the keep is from rules older than 5. A keep with both files is read from `state.rows`; 0.1.10 never opens, writes or removes `state.sqlite`, which may be removed by hand once no node will be given 0.1.9 or older again. A cluster that 0.1.10 makes anew starts on rules 5 at its first change. A cluster is made new with nodes of one release: `up` gives every control node of `cluster.toml` the release the file names, so it does; a cluster started by hand with a first control node of 0.1.9 or older is made on rules 1, and every node of 0.1.10 in it is held for good (`the cluster agreed this change by rules older than 5`).

#### From 0.1.6 to 0.1.7

Set `[release] version = "0.1.7"` and run `up` with 0.1.7's `virtax-install`: it updates the control nodes first, then each worker once its machines have moved off it and it holds nothing of them, then the ingress nodes. Release 0.1.7 adds no key to `cluster.toml`. It carries the host module for 0.1.6's kernels, and 0.1.6's guest kernel; its host module and the guest's init library are new.

Release 0.1.7 applies changes by rules 1 to 5, and 0.1.6 by rules 1 to 4, so the cluster stays on rules 4 while any node runs 0.1.6. Once the last node runs 0.1.7, the leader raises the rules to 5 when `raise_after` has passed, an hour unless given, and `vx cluster version` says when. Until the raise any node can be given 0.1.6 again; from the raise on none can, and a node of 0.1.6 or older is not let in (`the node's build cannot apply the rules the cluster has agreed to`). Rules 5 change how each node keeps the cluster's state: thing by thing, in a new store `state.rows` in its keep directory, so that a keep writes only what changed. The whole copy beside it is written one last time at the raise, and from then on a node that starts reads the new store. Lists keep their order; where that order decided something only by chance, such as which of several disks waiting for one image makes it, ids decide from rules 5.

Each worker's new host module is swapped as [above](#changing-and-upgrading-a-cluster): once the worker holds no machine and the module holds nothing that unloading it would lose, which `up` waits for and says it waits for. Machines keep moving straight between a worker on 0.1.6 and one on 0.1.7, which fetches the guest files it lacks, and through a point only when those cannot be fetched in time. A machine that runs takes 0.1.7's init library when it next starts, wakes or arrives on a worker of 0.1.7, as the upgrade's drains make it do, and nothing in it is ended.

The installer of 0.1.7 refuses, before it changes any host, a state directory that lacks a key or holds one it cannot read (`the installer's state lacks something it made for this cluster`: put it back from your own copy), and a host that runs with another cluster's keys (`the state is not the one this cluster was made with`). A second `up` waits for the first and says so.

What callers see change:

- A disk is fetched only from a public address, and an image also from a registry the cluster keeps credentials for: an image in a private registry needs `vx registry-credential create`, and a URL at a private address fails its disk, as does an image that no machine can run ([Disks](disks.md#four-ways-to-make-one)).
- A machine opens nothing to a node's address once its worker runs 0.1.7, and a net whose egress is nothing hears of no outside name ([Networks](networks.md#going-out)).
- A net's address that is its network's own, its gateway's or its last is refused as not of the network, and a `--from` block that is not an address or an address and prefix as not a block.
- A command started through the API with `keep` and a name is taken up again with `inside.join` wherever the machine runs ([Machines](machines.md#reaching-inside)).
- From rules 5 a disk or point can be doubtful, and is then neither copied nor started from (`DiskInDoubt`, [Disks](disks.md#when-a-copy-is-refused)).
- `vx machine wait` and `until` in the SDKs wait for a phase ([Machines](machines.md#phases)), and `vx machine move --wait` fails when the machine did not get there. `vx` shows control characters from a machine as visible escapes, init answers only the host, and a call of the API that leaves out a net's egress is refused (`vx` always gives it).

#### From 0.1.5 to 0.1.6

Set `[release] version = "0.1.6"` and run `up` with 0.1.6's `virtax-install`: it updates the control nodes first, then each worker once its machines have moved off it and it holds nothing of them, then the ingress nodes. Release 0.1.6 adds no key to `cluster.toml`, and its host module, the kernels it carries the module for, and the guest's kernel and init library are 0.1.5's, so machines keep moving straight between workers as before.

Release 0.1.6 applies changes by rules 1 to 4, and 0.1.5 by rules 1 to 3, so the cluster stays on rules 3 while any node runs 0.1.5. Once the last node runs 0.1.6, the leader raises the rules to 4 when `raise_after` has passed, an hour unless given, and `vx cluster version` says when:

```text
It applies changes by rules 3.
Every node can apply rules 4. They are raised at 2026-12-09 01:36:02Z, and from then on no node can be given a build that applies only rules 3.
```

After the raise it says `It applies changes by rules 4.` Until the raise any node can be given 0.1.5 again; from the raise on none can, and a node of 0.1.5 is not let in.

Rules 4 change when a copy of a disk and a capture of a machine are refused. Under rules 3 they are judged by the cluster's state as it is when the call comes in. From rules 4 on they are judged again by the state at the change the call proposed, so a copy or a capture asked in the very instant a move switches or a disk is let go is refused with the same answers ([When a copy is refused](disks.md#when-a-copy-is-refused)), instead of being made of a disk that no worker could open.

A worker of 0.1.6 also makes whole a layer that the cluster froze while the worker was letting its disk go, before it lets the disk go. A disk that an earlier release left with such a layer stays as it is until it is mended by hand: see [A disk with a layer that is not whole](cluster.md#a-disk-with-a-layer-that-is-not-whole).

#### From 0.1.4 to 0.1.5

Set `[release] version = "0.1.5"` and run `up` with 0.1.5's `virtax-install`, which waits for each drained worker as above: it updates the control nodes first, then each worker once its machines have moved off it, then the ingress nodes. Release 0.1.5 applies changes by rules 1 to 3, as 0.1.4 does, so the upgrade raises nothing. It adds no key to `cluster.toml`, and its host module, the kernels it carries the module for, and the guest's kernel and init library are 0.1.4's.

A worker getting ready to take a moving machine now fetches the guest files it lacks from the worker the machine runs on. So a machine whose files only its own worker keeps, such as one that took 0.1.4's library while it ran, moves straight once both workers of the move run 0.1.5, without being stopped and started again. While either of them runs 0.1.4, or when the files cannot be fetched in time, it moves through a point as before.

A worker of 0.1.5 also follows a target that serves each volume from one path at a time ([a target with several paths](#a-target-with-several-paths)), and a copy or a capture of a disk that is not yet let go, or was let go without being made whole, is refused and says what to do ([Disks](disks.md#when-a-copy-is-refused)). Neither needs anything from you.

#### From 0.1.3 to 0.1.4

Set `[release] version = "0.1.4"` and run `up`: it updates the control nodes first, then each worker once its machines have moved off it, then the ingress nodes. Release 0.1.4 applies changes by rules 1 to 3, as 0.1.3 does, so the upgrade raises nothing. It adds no key to `cluster.toml`, and its host module, the kernels it carries the module for and the guest's kernel are 0.1.3's.

The guest's init library is new. A machine that is running keeps the library it has until its worker next tells it begin, as a worker does when the machine starts, wakes or comes to it. The worker then hands it 0.1.4's library, and nothing in the machine is ended. A machine moves straight to another worker only when that worker makes the very guest files the machine runs on, and a worker on 0.1.4 and one on 0.1.3 do not. So while the two workers of a move run different releases, the move goes through a point: the machine's memory is saved to the pool and read back on the new worker, so the machine is held still longer than in a straight move, and it runs on there as after any move. A machine that was running before its worker was updated has taken the new library into the files it runs on, and no worker makes those files from its own: the worker on which it took the library keeps them, so the machine moves straight to that worker, and to any other it goes on moving through a point until it is stopped and started again, or until both workers of the move run 0.1.5 (see [above](#from-014-to-015)). A machine started on 0.1.4 moves straight between workers on 0.1.4.

Release 0.1.4 also mends what a worker does when a move goes wrong, and how init ends and restarts commands. A worker that finds less of a disk in the pool than the worker the machine came from left refuses to open it, and changes nothing of it in refusing. The worker a machine moved from keeps its disks until the new worker says it runs the machine. Init answers begin and stop when a command that cannot start is restarted, loses no end or restart of a command when its library changes, and keeps its stop within its bound after it kills a command. None of it needs anything from you: no setting, and nothing to do before or after the upgrade.

#### From 0.1.2 to 0.1.3

Set `[release] version = "0.1.3"` and run `up`: it updates the control nodes first, then each worker once its machines have moved off it, then the ingress nodes. Release 0.1.3 applies changes by rules 1 to 3, and 0.1.2 by rules 1 and 2, so the cluster stays on rules 2 while any node runs 0.1.2. Once the last node runs 0.1.3, the leader raises the rules to 3 when `raise_after` has passed, an hour unless given. Until the raise any node can be given 0.1.2 again; from the raise on none can, and a node of 0.1.2 is not let in.

Rules 3 change nothing in how a change is applied. They are for the form in which a node keeps the cluster's changes in its log and sends them to the other nodes: the change's own bytes with its place in the log, where the releases before keep and send text several times that size. An entry takes about a quarter of the room on disk and in memory, and one read back for a node that lags takes a twentieth of the time. Each node keeps its log in the new form from the first entry it writes after it has applied the raise, and reads both forms for as long as its log holds any of the old one.

Do not give a node 0.1.2 or older once the rules are 3. Such a release cannot read the new form: its program stops as it starts, with `cannot keep the log: expected value at line 1 column 1`, on a control node, a worker and an ingress node alike. It does not damage the log (only the log's own housekeeping files are rewritten), and given 0.1.3 again the node starts where it was.

Release 0.1.3 adds no key to `cluster.toml`, its host module is 0.1.2's, and its guest's files are 0.1.2's. From 0.1.1, upgrade as the notes below say for 0.1.2: the cluster stays on rules 1 while any node runs 0.1.1, and once the last node runs 0.1.3 the leader raises it straight to 3.

A cluster installed with 0.1.3 starts on rules 1 and raises itself straight to 3, once its nodes have been able to apply them for `raise_after`; `raise_after = 0` raises at once.

#### From 0.1.1 to 0.1.2

Set `[release] version = "0.1.2"` and run `up`: it updates the control nodes first, then each worker once its machines have moved off it, then the ingress nodes. Release 0.1.1 applies changes by rules 1 and release 0.1.2 by rules 1 and 2, so the cluster stays on rules 1 while any node runs 0.1.1. Once the last node runs 0.1.2, the leader raises the rules to 2 when `raise_after` has passed, an hour unless given. Until the raise any node can be given 0.1.1 again; from the raise on none can, and a node of 0.1.1 is not let in.

A range's `answers` and `largest_segment` and `[cluster] raise_after` are new in 0.1.2, and a node of 0.1.1 refuses a configuration that has them. `up` refuses to set them while any node runs another release, so upgrade every node to 0.1.2 without them, then add them and run `up` again.

A cluster installed with 0.1.2 starts on rules 1 as well and raises itself to 2 the same way, once its nodes have been able to apply them for `raise_after`; `raise_after = 0` raises at once.

## A release of your own

To run virtax from your own build, make a release on an Ubuntu 24.04 x86-64 machine set up with `./setup`:

```sh
./release/build 0.1.6
./release/publish 0.1.6 gs://your-bucket
```

`release/build` writes the release's files to `dist/0.1.6/`, with the host module built ahead of time for each tree kernel listed in `release/kernels`, only as the bytes its gate ran (`release/gated-modules`), and the module's source as a `.deb` and a `.rpm` for every other kernel. A release's host module has none of the test hooks the module's own tests are built with: `release/build` refuses a module that has them, and so does `virtax-install` on a worker (`virtax_host.ko was built with the module's test hooks: it is not installed`). `release/build-cli 0.1.6`, run on macOS, adds `vx` and `virtax-install` for that system. `release/publish` uploads them to a Google Cloud Storage bucket, with `install-vx.sh` and the SDKs' registries, and makes the version the newest unless given `--no-latest`. Then set `[release] url` to the bucket's address, `https://storage.googleapis.com/your-bucket`.
