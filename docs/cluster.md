# The cluster

A cluster is control nodes, workers and ingress nodes. Each runs one program: `virtax-control`, `virtax-worker` or `virtax-ingress`. Each is given a configuration file when it starts. One part of it, `[common]`, is the same on every node: the control nodes, the block machines' addresses come from, the ranges of outside addresses, the issuers of certificates, the services. The rest, `[own]`, is the node's own. `virtax-install` writes these files from `cluster.toml`: see [Installing](installing.md).

```text
$ vx node list
NAME       KIND     ADDRESS     MEMBERSHIP  PLACEMENT  HEALTH  BUILD             RULES
control-1  control  192.0.2.10                                 4c1d07e9a2b35f86  1-3
control-2  control  192.0.2.12                                 4c1d07e9a2b35f86  1-3
control-3  control  192.0.2.13                                 4c1d07e9a2b35f86  1-3
ingress-1  ingress  192.0.2.11  serving                alive   4c1d07e9a2b35f86  1-3
worker-1   worker   192.0.2.20  serving     included   alive   4c1d07e9a2b35f86  1-3
worker-2   worker   192.0.2.21  serving     included   alive   4c1d07e9a2b35f86  1-3
```

`vx node get` shows one node in full: for a worker, its processors, its memory and how much of it is in use and given to machines, its share of the pool, its own disk and what on it has not reached the pool yet, and the memory it has put away. `vx cluster totals` adds up the workers, machines, processors, memory and pool of the whole cluster, and `vx cluster pool` shows each volume of the pool, how much of it is used, and how much is handed to which worker.

## Control nodes

The control nodes are listed in the common configuration and do not change while the cluster runs. They elect a leader, which puts every change in order, and a change counts once more than half of them have agreed to it. With three control nodes the cluster keeps working while one is down. With five, while two are. `virtax-install` sets up one, three or five.

While a new leader is being elected, which takes a few seconds, changes are refused with `no control node is leading right now` and can be tried again. Reads go on: every node answers from its own copy of the state.

Every control node serves the API, and a console runs beside each one. `vx cluster leader` shows which node leads, and each new leader as it is elected.

## Workers and ingress nodes

A worker or an ingress node becomes a member when the cluster is told where to reach it:

```text
$ vx node join worker-3 worker 192.0.2.22
```

From then on the leader sends it every change, and it reports back what happens on it. A member that sends nothing for 30 seconds, or what its configuration says, is marked `dead`, and `alive` again as soon as it sends. Nothing is moved off a dead node: its machines are where it last said they were until it comes back.

## Builds and rules

Every node works out its copy of the state from the changes, with the program it runs. A cluster is upgraded one node at a time, so for a while its nodes run different builds. What keeps their copies the same is the cluster's rules: a number that says how changes are applied. Each build says which rules it can apply, oldest to newest (the `RULES` column, such as `1-3`), and the cluster applies changes by one of them. Rules can also change how a node keeps its copy of the changes and sends it to the other nodes, where a build before could not read the new way: rules 3 do that for the log (see [Upgrading](installing.md#from-012-to-013)).

When every node runs a build that can apply newer rules, the leader raises the cluster's rules to the newest they all can, and from that change on every node applies by them. It does not raise the moment it could: it waits until every node has been able to apply the newer rules, without a break, for `raise_after` of the common configuration, an hour unless given, and zero for at once. The wait starts again when a node says it applies less, when a node joins that cannot apply them, and when another control node becomes the leader. Until the raise, any node can still be given the build before again, so an upgrade can be taken back for that long after its last node; from the raise on it cannot. Rules are never lowered. Some operations need newer rules, such as `vx machine back`, which needs rules 2; until the cluster applies them, they are refused with `the cluster's nodes do not all run a build that can do this yet`. A node whose build cannot apply the cluster's rules is not let in. A member whose build cannot follow what the cluster has agreed is held up: it says why, which `vx node get` shows as `Held up by`, until it runs a build that can.

```text
$ vx cluster version
The cluster runs build 4c1d07e9a2b35f86.
These nodes run another build: worker-2.
It applies changes by rules 1.
A raise to rules 2 waits for: worker-2, which applies up to 1.
```

Once no node holds it back, `vx cluster version` says when the raise is due:

```text
It applies changes by rules 1.
Every node can apply rules 2. They are raised at 2026-12-04 17:20:00Z, and from then on no node can be given a build that applies only rules 1.
```

So an upgrade goes node by node, workers drained before they are updated, and the cluster raises its rules by itself once every node has run a build that can apply the newer ones for `raise_after`. `virtax-install up` does it in that order. In `cluster.toml`, `raise_after` goes under `[cluster]` in seconds; a node of a release from before the key refuses a configuration that has it, so `virtax-install` refuses to set it until the release says it knows it.

## Placement

A machine goes on a worker when it is made, started or woken, and when it moves. The cluster picks one of the workers that are serving, included and alive, and that have:

- at least as many processors as the machine,
- room for the machine's memory beside what is really in use on the worker now,
- room within the worker's ratio: the memory of all its machines, this one too, is no more than its memory times the ratio.

The ratio is how far a worker is overcommitted, because machines seldom use all the memory they are given. Each worker's configuration sets its own, and it is 2 until the worker says otherwise. Of the workers that can take the machine, it goes on the one that has been given the least for its size, so machines made at the same moment spread out. When none can take it, the request is refused with `no worker has room for the machine`.

`--on` on `vx machine create` and `--to` on `vx machine move` pick the worker yourself.

A stopped or hibernated machine is on no worker and uses nothing of any.

## A worker's settings

A worker's own configuration may set these; left out, a worker runs the default. In `cluster.toml` they are set on each `[[worker]]`, and `virtax-install` writes only what is set into the worker's configuration.

| Setting | Default | What it is |
| --- | --- | --- |
| `spare` | `2` | vmm processes started ahead, so that a machine starts without waiting for one |
| `overcommit` | `2.0` | how far placement may promise the worker's memory past what it has (a number no less than 1, or `"disabled"`) |
| `longest` | `8` | how many layers a region of a machine's memory may have before the worker merges some |
| `move_way` | `"straight"` | `"straight"`: a moving machine's memory goes to the other worker in rounds while it runs; `"pool"`: it is held still and handed over through the pool |
| `move_connections` | `"each"` | `"each"`: every call of a move has a connection of its own; `"shared"`: all of them go over one |
| `move_reader` | `"mapping"` | `"mapping"`: a moving machine's memory is read through a mapping of it; `"module"`: region by region through the host module. With `put_away`, `"module"` is the default and the only choice |
| `move_self_check` | `false` | whether the host module's reads are checked against a mapping; refused with `put_away` |
| `put_away` | none | the swap file, below |

### Putting memory away (the swap file)

A worker whose machines are promised more memory than it has can put their coldest pages in a file on its own disk, and bring them back when they are touched:

```toml
[[worker]]
name = "worker-1"
# ...
put_away = { file = "/var/lib/virtax/away/memory", size = "512G", keep = "32G" }
```

- `file` is the path of the file on the worker host.
- `size` is how large it is: how much memory can be put away. Sizes are bytes, or a number followed by `K`, `M`, `G`, `T` (or `KiB` to `TiB`), powers of 1024.
- `keep` is how much memory the worker's machines may hold before their pages are put away. Left out, it is the host's memory less 2 GiB or a sixteenth of it, whichever is more.

The worker makes the file when it starts: it creates the directory, makes the file `size` long with all its room taken on the disk at once, so the disk must have that much free, and then writes every byte of it once with zeros, so that putting memory away later never waits on the file system. Writing a large file takes minutes the first time (512 GiB at about 1 GB/s is about nine minutes). The worker says how far it is every 10 seconds, and starts putting memory away when it is done. A file of the same size that is at the path already, with every byte of it written, is kept as it is, so a restart is quick. One of another size, or one whose room was taken but never written, is made anew and written once. If the room is not there, the worker does not start and says `room for … cannot be kept in …`. When the worker is started again while the host module still has pages put away, the file is left as it is. Its log at the start says which: `kept as it was`, or `made and written once with zeros` with why and the time it took.

It needs a host module that can put memory away (ABI 2 or later): a worker with `put_away` refuses to start on an older module (`… speaks ABI 1 … needs ABI 2 or later`) or with none loaded. It also refuses `move_reader = "mapping"` and `move_self_check = true`, as both would bring every page put away back into memory. `virtax-install` refuses the same in `cluster.toml`.

When the file is full, a machine that must bring a page back waits for room, and a machine moving to the worker is refused there (`the put-away file of this worker is full`).

To turn it off, remove `put_away` and run `virtax-install up` again: the worker is drained and restarted. Once no page is put away any more, the worker turns the host module's putting away off at that start. While some still are, it says so in its log, and the module goes on until they are all back.

To see it working, `vx node get worker-1` shows `Memory put away` and `Room to put away` as the worker reports them, and the worker logs `machines' memory beyond what they may hold is put away`, with the file, `keep` and the room, when it starts.

## Moving machines

Two settings of the common configuration say how long a moving machine is held still: `move_still`, what a move aims at, 0.05 seconds (50 ms) unless given; and `move_still_at_most`, the longest a machine may be held still before the move's switch is called off, 1 second unless given. Both are in seconds, and `move_still` may not be longer than `move_still_at_most`. In `cluster.toml` they go under `[cluster]` by the same names, and `virtax-install` writes them into every node's configuration; it refuses what a worker would refuse at its start. Left out, the nodes run the defaults. `vx machine move --held-still-at-most` sets the second for one move. [Moving a running machine](points.md#moving-a-running-machine) says what a move does.

## Taking a worker out of service

```text
$ vx node exclude worker-2
$ vx node drain worker-2
Worker worker-2 is draining.
```

`exclude` stops new machines from being placed on the worker. The ones it has stay and keep running. `include` undoes it.

`drain` does that and also moves every running or paused machine off the worker, two at a time, without stopping them. The worker is `drained` once no machine is on it. `undrain` lets it serve again. A drained worker can leave the cluster with `vx node leave`, and so can an ingress node at any time. An ingress node that leaves cuts the connections through it.

## Following what happens

`vx cluster events` shows every change as the cluster agrees on it, each with its place in the cluster's history:

```text
$ vx cluster events --machine mch_4e2d81f6a09c4b37d512
2026-12-01 16:12:31Z  1043  machine-created  mch_4e2d81f6a09c4b37d512
2026-12-01 16:12:35Z  1047  machine-phase  mch_4e2d81f6a09c4b37d512 stopped → running
2026-12-01 16:14:41Z  1102  point-captured  pnt_6f2b9c0e4a7d4183b5e9
```

It runs until you interrupt it. `--after` starts from an earlier place, to catch up on what you missed, and `--node` shows only what is about one node. Moves, hibernations and starts that are called off show as `machine-called-off`, with why.

What happens to a machine shows one change at a time, however close together it happens: a machine that stops and is started again at once shows both changes of phase, each at its own place. Anything else that changes twice in a moment may show once, at the later place. Only when a control node could not follow each change (it fell behind, or was handed the cluster's state whole) does what happened to machines in that stretch show together, at its last place; the node then counts it in `virtax.events.merged` and says so in its log. One place can have several events, so to catch up after an interruption give `--after` the place before the last one you saw, and drop what you already have of that place. `vx cluster events` does this itself when its connection breaks.
