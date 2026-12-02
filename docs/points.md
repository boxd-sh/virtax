# Points, hibernation and moving

A point is a machine at one instant: its memory, its processors and its devices, and what each of its disks held, all of the same moment. You make machines from points. Nothing is ever restored to a point, and a point never changes.

What other systems call a fork, a snapshot, a template or a rollback is something you put together from points and disks.

## Taking a point

```text
$ vx machine capture mch_4e2d81f6a09c4b37d512 --name before-upgrade
        ID: pnt_6f2b9c0e4a7d4183b5e9
      Name: before-upgrade
   Machine: mch_4e2d81f6a09c4b37d512
     Ready: no
      Kind: oci
Processors: 2
    Memory: 2 GiB
     Disks: boot  dsk_0c7e4a19b5d24f68a3b2
            data  dsk_93a1f05c6e2b4d78c4f0
```

A running machine is held still for an instant, while its memory and every one of its disks are marked at the same moment. Then it runs on. Nothing is copied: from that instant on, the machine writes to new layers, and the point keeps the old ones. You can capture a running, a paused or a hibernated machine. A hibernated machine is not woken for it.

The point's disks are frozen copies of the machine's disks at that instant. They are listed under `Disks`, by the names the machine has for them.

The point can be used at once on the worker its machine was on. It is ready, and any worker can start a machine from it, once its memory and disks are all in the pool. `vx point wait` waits for that.

## Starting a machine from a point

A machine started from a point carries on where the point's machine was, with the same memory and the same programs running. It is of the point's kind and size, and an oci machine runs what the point's machine ran, with the same variables and secrets.

Its devices line up with the point's by name. Its boot disk is a copy of the point's boot disk, which you make first. The very disk the point was taken of also works, as long as nothing has written to it since. Every other block of the point needs a disk too, and every net of the point needs a net, which can be on another network:

```text
$ vx disk copy dsk_0c7e4a19b5d24f68a3b2 --name api-2-boot
$ vx disk copy dsk_93a1f05c6e2b4d78c4f0 --name api-2-data
$ vx machine create dsk_5a8e2f31c09b4d67e1a4 --point pnt_6f2b9c0e4a7d4183b5e9 --name api-2 \
    --block data=dsk_b1e07c4d29a54f8396d2 \
    --net eth0=net_7c1e5a90b2d44f0e8a31
```

The two disks in `vx machine create` are the copies the first two commands made.

Each net gets a new address unless you give one, since the point's machine may still have the old one. Inside an oci machine init changes each net to its new address and tells the guest services that the machine was carried on from a point. An efi machine sees its old network card go and a new one appear, and asks for its settings again. Anything else that must not be the same in two machines, such as an id a program generated at its first start, is for the programs inside to put right.

On a worker that does not have the point's memory yet, the machine starts once that memory has been brought from the pool.

A point keeps its machine's labels and tags, and so does a machine made from it, unless you give others. A point outlives the machine it was taken of. Removing a point removes its frozen disks too. Machines and disks made from it keep everything they share with it.

```text
$ vx point remove pnt_6f2b9c0e4a7d4183b5e9
```

## Hibernating and waking

```text
$ vx machine hibernate mch_4e2d81f6a09c4b37d512
Hibernating machine mch_4e2d81f6a09c4b37d512
$ vx machine wake mch_4e2d81f6a09c4b37d512
Waking machine mch_4e2d81f6a09c4b37d512
```

A hibernated machine's memory is put in the pool, and the machine stops using a worker: no processors and no memory there. It stays the same machine, with its id, name, devices, disks and addresses. When it wakes, it carries on where it left off on whichever worker has room, which need not be the one it left.

A machine is hibernated and woken only when you ask. Nothing wakes it by itself yet: not a connection arriving for it, and not a packet from another machine.

## Moving a running machine

```text
$ vx machine move mch_4e2d81f6a09c4b37d512 --to worker-3
The machine mch_4e2d81f6a09c4b37d512 is moving.
```

The machine keeps running while it moves. Its memory is copied to the new worker in rounds while it runs, and it is held still only for the last, short round. Its disks stay where they are, in the pool. Its connections go with it.

The answer comes at once. While the move is under way, `vx machine get` shows both workers:

```text
    Worker: worker-1
 Moving to: worker-3
```

Without `--to`, the cluster picks a worker with room. A move that cannot finish is called off: the machine stays where it was, running, and `vx cluster events` says why.
