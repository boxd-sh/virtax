# Disks

A disk is block storage that exists on its own. A machine uses it as one of its blocks, and when the machine is removed the disk stays, its boot disk too. Disks are kept in the pool, so a disk can be used by a machine on any worker.

A disk is used by at most one machine at a time. To give the same data to a second machine, copy the disk.

## Four ways to make one

`vx disk create` makes an empty disk with an ext4 file system on it. It is ready a moment later, once the file system has been made:

```text
$ vx disk create 20G --name data
   ID: dsk_c40e9b1d7f2a4e85b6d1
 Name: data
 Size: 20 GiB
State: making
```

`vx disk from-image` makes a disk from an OCI image, for an oci machine to start from. The answer comes at once, and the disk is `making` until the image has been fetched and turned into a block. An image is fetched once, however many disks are made from it. The disk is 10 GiB, or as large as the image's files need and 1 GiB more when that is more. It keeps what the image says to run, and a machine started from it runs that unless you say otherwise.

```text
$ vx disk from-image docker.io/library/postgres:17 --name db-boot
$ vx disk wait dsk_18d4e2a7c06b4f93a5e1
The disk dsk_18d4e2a7c06b4f93a5e1 is ready.
$ vx disk get dsk_18d4e2a7c06b4f93a5e1
       ID: dsk_18d4e2a7c06b4f93a5e1
     Name: db-boot
     Size: 10 GiB
    State: ready
    Image: docker.io/library/postgres:17
  Command: docker-entrypoint.sh postgres
Variables: GOSU_VERSION
           LANG
           PATH
           PGDATA
           PG_MAJOR
           PG_VERSION
```

An image from a private registry needs a sign-in. Save it once as registry credentials, with the password read from standard input or kept in a secret, and name the credentials when you make a disk. The password is never shown again. An image named without a registry is Docker Hub's, written `docker.io`.

```text
$ vx registry-credential create ghcr.io --username robot --password sto_3f9a1c27b04d4e6a9c15/ghcr --name builds
$ vx disk from-image ghcr.io/team/app:1.4 --credentials rgc_7b21e0c94d3f4a68b2e5
```

For a single image, `--username` with `--password` or `--password-stdin` on `vx disk from-image` signs in without saving anything.

`vx disk from-url` downloads a raw disk image byte for byte, such as a system for an efi machine to boot. The disk is as large as the image.

`vx disk copy` makes a disk that holds what another one holds at this instant. Nothing is copied: the two share what was there, and each writes to a layer of its own from then on. A copy is ready at once and costs nothing until one of them writes.

A disk that cannot be made, because its image or its address cannot be read, shows `State: failed` and why, and never becomes ready. Remove it and make another.

## What a flush keeps

A machine's flush, such as a database's `fsync`, is answered as soon as the storage server on its worker has the write, in memory: it waits neither for the worker's own disk nor for the pool. The worker writes it out and pushes it to the pool in the background. A worker that is told to stop pushes everything it has first, so stopping, draining or upgrading a worker loses nothing. Only a worker that dies without warning loses what it had not pushed yet, and that is never more than what one layer is allowed to have unpushed. Workers are built not to die that way: each has two power feeds, and every stop is announced. There is no setting that makes a disk answer a flush later, once the write is in the pool.

So a fast flush in a benchmark measures the worker's memory, not the pool.

## Copies and consistency

A copy of a disk that a running machine is writing to holds what was on the disk at that instant, as if the power had been cut. Most file systems and databases recover from that, but programs that keep state in memory lose it. When you need a machine's disks and its memory of the same instant, take a point instead: see [Points](points.md).

## When a copy is refused

A copy is made only of what is in the pool for certain. In two cases it is refused, nothing is made, and `vx` exits with 4:

- `another worker has not let the disk go yet`: the machine that has the disk is on its way between two workers, or has just stopped or hibernated and its worker has not let the disk go yet. The answer names that worker. Ask again a moment later, and the same call goes through.
- `the disk was let go by a move that did not finish, and its newest writes were never made whole in the pool`: a move of the disk's machine was agreed, and the machine never came to run on the worker it moved to. Nothing of the disk is lost. Start the machine and stop it once, and the same call then goes through. When the answer names a worker, the machine has to run on that worker to make the disk whole; started on another, it may not start, and then says that its disk is not whole in the pool.

## Growing

```text
$ vx disk grow dsk_c40e9b1d7f2a4e85b6d1 40G
The disk dsk_c40e9b1d7f2a4e85b6d1 is 40 GiB.
```

A disk can be made larger, never smaller. A running machine that has the disk sees the new size at once. In an oci machine init grows an ext4 file system it has mounted to fill the disk. In an efi machine the system inside does that itself.

## Frozen disks

The disks of a point are frozen: they never change. A frozen disk can be copied, and no machine can use it as a block. To start a machine from what a frozen disk holds, copy it first. `vx disk list --frozen` lists them.

## Removing

A disk that no machine uses and no point holds can be removed. Removing a disk does not take away what its copies share with it: they keep everything they hold.

```text
$ vx disk list --unused
$ vx disk remove dsk_c40e9b1d7f2a4e85b6d1
Removed the disk dsk_c40e9b1d7f2a4e85b6d1.
```
