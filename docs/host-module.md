# The host module

Every worker runs virtax's host module, `virtax_host.ko`: the memory of the machines on the worker lives in it. It is
written in Zig and C, and it needs Linux 6.17 or later. A worker gets it in one of two ways.

- **Built on the host**, on every kernel but the ones the release names: Ubuntu's, Debian's and any distribution's.
  The release carries the module's source as a package, `virtax-host-dkms_<version>_all.deb` and
  `virtax-host-dkms-<version>.noarch.rpm`. DKMS builds it on the host, for the running kernel and again by itself for
  every kernel the host gets after, with the compiler that built each kernel and never another. What the host needs
  from its distribution: the kernel's headers (`linux-headers-$(uname -r)`, `kernel-devel-$(uname -r)`), the compiler
  that built the kernel, of its kind and major version (gcc 15 for Ubuntu 26.04's kernels, gcc 13 for 24.04's), and
  `dkms` 3.0.11 or later, which brings `make`.
- **Built ahead of time**, for the kernels the release names (`kernel_releases` in its `manifest.json`):
  `6.17.0-boxd+`, the kernel boxd's own workers run. On it a worker gets the very file the module's tests ran against,
  and needs neither a compiler nor its kernel's headers. A kernel's name is not enough: the module is for a kernel of
  that name built by the same compiler, as the manifest's `kernel_compilers` names it and the kernel says of itself
  (`CONFIG_CC_VERSION_TEXT` in `/boot/config-$(uname -r)`, or `/proc/version`); another kernel of that name takes the
  package.

## What `virtax-install up` does

On a worker whose kernel the release has a module for, `up` installs that module. On any other kernel of 6.17 or
later it installs the release's package with `apt`: first the kernel's headers (`linux-headers-$(uname -r)`) and the
compiler that built the kernel, when they are not there, then the package, each without what it only recommends, and
it loads the module DKMS built once the module says the release's source. It finds whether all of that can be had,
and that the worker reaches its distribution's archive, before it changes any host, and refuses a worker that cannot
have it in words that name what is missing. Installing the package by hand, below, is for other
systems, such as Fedora, which `up` does not install.

A worker gets its module one way only. Where the release's own module is installed, the package leaves the host
(`modprobe` would otherwise take DKMS's module before it), and where DKMS's module is installed, a module an earlier
release put in `/lib/modules/$(uname -r)/extra/` leaves; each once the other is in place, and the module loaded stays
loaded.

A loaded module is replaced only when the release's module is built from another source than the loaded one, never
for a new version alone, and only on a drained worker whose module holds nothing that unloading it would lose. `up`
tells the loaded module's source from the module itself when DKMS built it (`virtax_source`), and from what it
recorded when it installed a module built ahead of time (`/var/lib/virtax/host-module-sources`: the file's sha256,
its source's and its kernel, a line each). A loaded module whose source cannot be told counts as another, and is
replaced on its drained worker.

## What the package holds and does

The package puts the source in `/usr/src/virtax-host-<version>/`: the module's C, the C that Zig writes out of its Zig
(`host.c`, made by the release from the Zig at the release's commit), `zig.h` with its MIT licence
(`zig-kernel/LICENSE-zig`), the `Makefile` and `compiler` script that build it, and `dkms.conf`. The release builds its
own modules with the same `Makefile`, so on the same kernel with the same compiler the two are the same module.

`source.sha256` lists every file of the source with its sha256. The sha256 of that list is the source's own, which the
release names (`host_module_source` in `manifest.json`) and the module says of itself:

```
cd /usr/src/virtax-host-<version> && sha256sum --check source.sha256
sha256sum source.sha256
modinfo -F virtax_source virtax_host
modinfo -F version virtax_host
```

A module DKMS builds is not measured against the module's bound of 1024 bytes of stack a function, as a release's
are: on a kernel whose configuration makes frames larger, such as one with KASAN, the kernel's build only warns when a
frame passes the kernel's own `CONFIG_FRAME_WARN` (1024 on Ubuntu, 2048 on Fedora), and builds the module all the
same.

A module built ahead of time says no version and no source: its bytes stay the same from release to release while its
source does.

The package depends on `dkms` 3.0.11 or later, which brings `gcc` and `make` on Ubuntu, Debian and Fedora. Installing
it adds the source to DKMS and builds and installs the module for every kernel on the host that has its headers.
DKMS builds the module only for kernels of 6.17 or later and x86-64; on an older kernel it says so, and the package
ends by saying that the running kernel has no `virtax_host`. When the build for the running kernel fails, the
installation fails, with the place of DKMS's log.

## Installing it by hand

On Ubuntu and Debian, with the headers of the running kernel:

```
sudo apt-get install linux-headers-$(uname -r) ./virtax-host-dkms_<version>_all.deb
sudo modprobe virtax_host
cat /sys/module/virtax_host/parameters/abi
```

On Fedora, `dnf` installs `dkms` with the headers of the newest kernel it can find, and that kernel too, which may not
be the one running. Add the running kernel's headers and build for it:

```
sudo dnf install ./virtax-host-dkms-<version>.noarch.rpm kernel-devel-$(uname -r)
sudo dkms autoinstall -k $(uname -r)
sudo modprobe virtax_host
```

`dkms status virtax-host` lists the kernels the module is built and installed for.

## A new kernel

When the host gets another kernel with its headers, DKMS builds the module for it by itself: on Ubuntu, the
`linux-generic` and `linux-generic-hwe-*` packages bring the headers with each kernel, and on Fedora the `dkms` package
asks for `kernel-devel` to match every kernel. A kernel that comes without its headers gets no module, and the worker
does not start on it until its headers are installed (`apt-get install linux-headers-$(uname -r)` or
`dnf install kernel-devel-$(uname -r)`, then `dkms autoinstall -k $(uname -r)`) or `virtax-install up` runs again.

A version of the package replaces the others only on the kernels it is built for: a kernel without its headers keeps
the module it has, of the version before, and that version stays in DKMS until no kernel has it installed. After a
downgrade, the newer version kept that way is the one DKMS builds for a kernel the host gets later, since DKMS builds
the newest version it has. `dkms status virtax-host` shows it; to keep the version the package has, remove the newer
one, then build for the kernels that lack the module:

```
sudo dkms remove -m virtax-host -v <newer version> --all
sudo dkms autoinstall
```

## Secure Boot

With Secure Boot on, a kernel loads only modules signed by a key it trusts. DKMS signs every module it builds with a
machine owner key (MOK) it makes on its first build: `/var/lib/shim-signed/mok/MOK.der` on Ubuntu,
`/var/lib/dkms/mok.pub` on Fedora. Enrol that key once, then reboot and confirm it in the firmware's screen:

```
sudo mokutil --import /var/lib/shim-signed/mok/MOK.der
```

Until it is enrolled, `modprobe virtax_host` fails with `Key was rejected by service`. When Secure Boot is on and the
key is not enrolled, installing the package says so in one line, with the command to run.

## Removing it

Removing the package removes the module from every kernel and the source from DKMS. A module that is loaded stays
loaded: what it holds (regions, memory layers, pages put away) outlives the programs that use it, so only its operator
unloads it (`rmmod virtax_host`), once the worker holds nothing.
