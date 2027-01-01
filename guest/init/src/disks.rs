use std::collections::{BTreeMap, BTreeSet};
use std::ffi::{CStr, CString};
use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom};
use std::os::fd::{AsFd, AsRawFd, BorrowedFd, OwnedFd};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{FileExt, MetadataExt};
use std::path::{Path, PathBuf};

use crate::mount;

const BOOT: &str = "boot";
const ASSETS: &CStr = c"/virtax";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Ext4,
    Xfs,
    Btrfs,
    Erofs,
}

impl Kind {
    fn name(self) -> &'static str {
        match self {
            Self::Ext4 => "ext4",
            Self::Xfs => "xfs",
            Self::Btrfs => "btrfs",
            Self::Erofs => "erofs",
        }
    }

    fn of(start: &[u8]) -> Option<Self> {
        let at = |offset: usize, length: usize| start.get(offset..offset + length);
        if at(1080, 2) == Some(&[0x53, 0xef]) {
            Some(Self::Ext4)
        } else if at(0, 4) == Some(b"XFSB") {
            Some(Self::Xfs)
        } else if at(65600, 8) == Some(b"_BHRfS_M") {
            Some(Self::Btrfs)
        } else if at(1024, 4) == Some(&[0xe2, 0xe1, 0xf5, 0xe0]) {
            Some(Self::Erofs)
        } else {
            None
        }
    }
}

fn other(why: String) -> io::Error {
    io::Error::other(why)
}

fn read_at(directory: BorrowedFd<'_>, name: &str) -> io::Result<Vec<u8>> {
    let name = CString::new(name).map_err(|_| other(format!("{name} is not a name")))?;
    let file = mount::open_at(directory, &name, libc::O_RDONLY)?;
    let mut bytes = Vec::new();
    File::from(file).read_to_end(&mut bytes)?;
    Ok(bytes)
}

fn device(sys: BorrowedFd<'_>, block: &str) -> io::Result<String> {
    let blocks = mount::open_at(sys, c"block", libc::O_RDONLY | libc::O_DIRECTORY)?;
    let mut entries = nix::dir::Dir::from_fd(blocks).map_err(io::Error::from)?;
    let directory = entries.as_raw_fd();
    // SAFETY: the directory descriptor stays open for as long as `entries` lives, beyond this borrow.
    let directory = unsafe { BorrowedFd::borrow_raw(directory) };
    let names: Vec<String> = entries
        .iter()
        .filter_map(Result::ok)
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .filter(|name| !name.starts_with('.'))
        .collect();
    names
        .into_iter()
        .find(|name| {
            read_at(directory, &format!("{name}/serial"))
                .is_ok_and(|serial| String::from_utf8_lossy(&serial).trim() == block)
        })
        .ok_or_else(|| other(format!("the machine has no block named {block}")))
}

fn kind(dev: BorrowedFd<'_>, device: &str) -> io::Result<Kind> {
    let name = CString::new(device).map_err(|_| other(format!("{device} is not a name")))?;
    let file = File::from(mount::open_at(dev, &name, libc::O_RDONLY)?);
    let mut start = vec![0u8; 65600 + 64];
    let read = file.read_at(&mut start, 0)?;
    start.truncate(read);
    Kind::of(&start).ok_or_else(|| other(format!("{device} holds no file system init knows")))
}

fn fresh(device: &str, dev: BorrowedFd<'_>, kind: Kind) -> io::Result<OwnedFd> {
    match by_path(device, kind) {
        Ok(mounted) => Ok(mounted),
        Err(error) => {
            tracing::warn!(device, %error, "cannot mount the disk by its path; mounting it by its name");
            by_name(device, dev, kind)
        }
    }
}

fn done(result: libc::c_int) -> io::Result<()> {
    match result {
        0 => Ok(()),
        _ => Err(io::Error::last_os_error()),
    }
}

/// Mounts `device` from `/dev/{device}`, so that the machine reads where its
/// disk is mounted from as a path it can open. The machine's own /dev may not
/// be there yet, so it is mounted from a thread whose root is a small tree of
/// its own with the devices at /dev.
fn by_path(device: &str, kind: Kind) -> io::Result<OwnedFd> {
    let source = format!("/dev/{device}");
    apart(|| {
        let root = mount::detached("tmpfs")?;
        // SAFETY: fchdir to the open tmpfs, which only this thread's lookups start from.
        done(unsafe { libc::fchdir(root.as_raw_fd()) })?;
        // SAFETY: mkdir with a C string, in the tmpfs.
        done(unsafe { libc::mkdir(c"dev".as_ptr(), 0o755) })?;
        let devices = mount::detached("devtmpfs")?;
        mount::attach(devices.as_fd(), c"dev")?;
        // SAFETY: chroot into the working directory, the tmpfs, for this thread alone.
        done(unsafe { libc::chroot(c".".as_ptr()) })?;
        let context = mount::Context::open(kind.name())?;
        context.set("source", &source)?;
        context.mount(0)
    })
}

/// Mounts `device` by its name in the machine's devices, from a thread whose
/// working directory is its own, so that init's stays where it is.
fn by_name(device: &str, dev: BorrowedFd<'_>, kind: Kind) -> io::Result<OwnedFd> {
    apart(|| {
        // SAFETY: fchdir to an open directory, for this thread alone, so that the device's name
        // is found relative to it.
        done(unsafe { libc::fchdir(dev.as_raw_fd()) })?;
        let context = mount::Context::open(kind.name())?;
        context.set("source", device)?;
        context.mount(0)
    })
}

/// Does `work` on a thread whose root and working directory are its own:
/// whatever it changes of them, init's other threads keep theirs.
fn apart<T: Send>(work: impl FnOnce() -> io::Result<T> + Send) -> io::Result<T> {
    std::thread::scope(|scope| {
        scope
            .spawn(|| {
                // SAFETY: unshare(CLONE_FS) gives this thread alone its own root and working directory.
                done(unsafe { libc::unshare(libc::CLONE_FS) })?;
                work()
            })
            .join()
            .unwrap_or_else(|_| {
                Err(other(
                    "a disk's work on a thread of its own panicked".into(),
                ))
            })
    })
}

/// The machine's root, from which a disk's path is walked.
fn machine_root() -> io::Result<OwnedFd> {
    mount::open_at(
        // SAFETY: AT_FDCWD names no descriptor to borrow; an absolute path ignores it.
        unsafe { BorrowedFd::borrow_raw(libc::AT_FDCWD) },
        c"/",
        libc::O_PATH | libc::O_DIRECTORY,
    )
}

/// Where a disk's path is, from `root`: the directory that holds it and its
/// name there ([`crate::way::place`]). A path not from "/" is no disk's.
fn spot(root: &OwnedFd, at: &Path, make: bool) -> io::Result<(OwnedFd, CString)> {
    let bytes = at.as_os_str().as_bytes();
    if bytes.first() != Some(&b'/') {
        return Err(other(format!(
            "a disk's path is named from /, and {} is not",
            at.display()
        )));
    }
    let (holding, name) = crate::way::place(root, bytes, make)?;
    let name = CString::new(name).map_err(|_| other(format!("{} is not a path", at.display())))?;
    Ok((holding, name))
}

/// The unique id of the mount that `name` in `holding` reaches, a link at it
/// not followed.
fn id_at(holding: &OwnedFd, name: &CStr) -> Option<u64> {
    // SAFETY: statx writes into a zeroed statx that lives across the call.
    let mut seen: libc::statx = unsafe { std::mem::zeroed() };
    // SAFETY: statx with an open directory, a C string and an out struct of the right type.
    let done = unsafe {
        libc::statx(
            holding.as_raw_fd(),
            name.as_ptr(),
            libc::AT_SYMLINK_NOFOLLOW,
            STATX_MNT_ID_UNIQUE,
            &raw mut seen,
        )
    };
    (done == 0 && seen.stx_mask & STATX_MNT_ID_UNIQUE != 0).then_some(seen.stx_mnt_id)
}

/// Does `work` with the name a disk's path has in the directory that holds
/// it, on a thread whose working directory is that directory: what it does
/// by that name is done there and nowhere else. With `mark`, only while the
/// mount the name reaches is that one.
fn at_spot<T: Send, E: From<io::Error> + Send>(
    root: &OwnedFd,
    at: &Path,
    mark: Option<u64>,
    work: impl FnOnce(&OwnedFd, &CStr) -> Result<T, E> + Send,
) -> Result<T, E> {
    let (holding, name) = spot(root, at, false)?;
    if let Some(id) = mark
        && id_at(&holding, &name) != Some(id)
    {
        return Err(E::from(other(format!(
            "the mount at {} is not the one init made there",
            at.display()
        ))));
    }
    let mut worked = None;
    apart(|| {
        // SAFETY: fchdir to the open directory that holds the name, for this thread alone.
        done(unsafe { libc::fchdir(holding.as_raw_fd()) })?;
        worked = Some(work(&holding, &name));
        Ok(())
    })?;
    worked.unwrap_or_else(|| Err(E::from(other("a disk's work was not done".into()))))
}

const SUPERBLOCK: usize = 1024;
const EXT4_IOC_RESIZE_FS: libc::c_ulong = 0x4008_6610;

struct Disk {
    device: String,
    kind: Kind,
}

fn little(superblock: &[u8], at: usize) -> u64 {
    superblock
        .get(at..at + 4)
        .and_then(|bytes| <[u8; 4]>::try_from(bytes).ok())
        .map_or(0, |bytes| u64::from(u32::from_le_bytes(bytes)))
}

fn growth(superblock: &[u8], disk: u64) -> Option<(u64, u64)> {
    if superblock.get(0x38..0x3a) != Some(&[0x53, 0xef]) {
        return None;
    }
    let block = 1024u64.checked_shl(u32::try_from(little(superblock, 0x18)).ok()?)?;
    let mut blocks = little(superblock, 0x04);
    if little(superblock, 0x60) & 0x80 != 0 {
        blocks |= little(superblock, 0x150) << 32;
    }
    let wanted = disk / block;
    (wanted > blocks).then_some((blocks, wanted))
}

pub struct Devices {
    sys: OwnedFd,
    dev: OwnedFd,
}

impl Devices {
    pub fn open() -> io::Result<Self> {
        Ok(Self {
            sys: mount::detached("sysfs")?,
            dev: mount::detached("devtmpfs")?,
        })
    }

    pub fn device(&self, block: &str) -> io::Result<String> {
        device(self.sys.as_fd(), block)
    }

    fn mount(&self, block: &str) -> io::Result<(OwnedFd, Disk)> {
        let device = self.device(block)?;
        let kind = kind(self.dev.as_fd(), &device)?;
        let mounted = fresh(&device, self.dev.as_fd(), kind)?;
        Ok((mounted, Disk { device, kind }))
    }

    fn grow(&self, disk: &Disk, at: &Path) {
        if disk.kind != Kind::Ext4 {
            return;
        }
        match self.grown(&disk.device, at) {
            Ok(Some((from, to))) => {
                tracing::info!(device = %disk.device, from, to, "the file system grew to its disk");
            }
            Ok(None) => {}
            Err(error) => {
                tracing::warn!(device = %disk.device, %error, "cannot grow the file system")
            }
        }
    }

    fn grown(&self, device: &str, at: &Path) -> io::Result<Option<(u64, u64)>> {
        let name = CString::new(device).map_err(|_| other(format!("{device} is not a name")))?;
        let mut device = File::from(mount::open_at(self.dev.as_fd(), &name, libc::O_RDONLY)?);
        let size = device.seek(SeekFrom::End(0))?;
        let mut superblock = [0u8; SUPERBLOCK];
        device.read_exact_at(&mut superblock, SUPERBLOCK as u64)?;
        let Some((from, to)) = growth(&superblock, size) else {
            return Ok(None);
        };
        let root = File::open(at)?;
        if root.metadata()?.dev() != device.metadata()?.rdev() {
            return Err(other(format!(
                "{} does not hold the disk's file system",
                at.display()
            )));
        }
        // SAFETY: EXT4_IOC_RESIZE_FS reads one u64 from a local that lives across the call.
        if unsafe { libc::ioctl(root.as_raw_fd(), EXT4_IOC_RESIZE_FS, &raw const to) } < 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(Some((from, to)))
    }
}

pub struct Mounted {
    pub block: String,
    pub at: PathBuf,
}

impl Mounted {
    pub fn boot() -> Self {
        Self {
            block: BOOT.to_owned(),
            at: PathBuf::from("/"),
        }
    }
}

#[derive(Default)]
struct Failing(BTreeSet<String>);

impl Failing {
    fn first(&mut self, block: &str) -> bool {
        self.0.insert(block.to_owned())
    }

    fn over(&mut self, block: &str) {
        self.0.remove(block);
    }

    fn keep(&mut self, disks: &[Mounted]) {
        self.0
            .retain(|block| disks.iter().any(|disk| disk.block == *block));
    }
}

pub struct Fitting {
    devices: Devices,
    named: BTreeMap<String, String>,
    failing: Failing,
}

impl Fitting {
    pub fn open() -> io::Result<Self> {
        Ok(Self {
            devices: Devices::open()?,
            named: BTreeMap::new(),
            failing: Failing::default(),
        })
    }

    pub fn fit(&mut self, disks: &[Mounted]) {
        self.named
            .retain(|block, _| disks.iter().any(|disk| disk.block == *block));
        self.failing.keep(disks);
        for disk in disks {
            match self.fitted(disk) {
                Ok(grown) => {
                    if let Some((from, to)) = grown {
                        tracing::info!(block = %disk.block, from, to, "the file system grew to its disk");
                    }
                    self.failing.over(&disk.block);
                }
                Err(error) => {
                    if self.failing.first(&disk.block) {
                        tracing::warn!(block = %disk.block, at = %disk.at.display(), %error, "cannot grow the file system");
                    }
                }
            }
        }
    }

    fn fitted(&mut self, disk: &Mounted) -> io::Result<Option<(u64, u64)>> {
        if let Some(device) = self.named.get(&disk.block) {
            let grown = self.devices.grown(device, &disk.at);
            if grown.is_ok() {
                return grown;
            }
            self.named.remove(&disk.block);
        }
        let device = self.devices.device(&disk.block)?;
        let grown = self.devices.grown(&device, &disk.at)?;
        self.named.insert(disk.block.clone(), device);
        Ok(grown)
    }
}

fn classic(
    source: &CStr,
    at: &CStr,
    kind: &CStr,
    flags: libc::c_ulong,
    data: &CStr,
) -> io::Result<()> {
    // SAFETY: mount(2) with C strings.
    let done = unsafe {
        libc::mount(
            source.as_ptr(),
            at.as_ptr(),
            kind.as_ptr(),
            flags,
            data.as_ptr().cast(),
        )
    };
    match done {
        0 => Ok(()),
        _ => Err(io::Error::last_os_error()),
    }
}

fn place(at: &Path) -> io::Result<CString> {
    std::fs::create_dir_all(at)?;
    CString::new(at.as_os_str().as_bytes())
        .map_err(|_| other(format!("{} is not a path", at.display())))
}

const LINKS: [(&str, &str); 5] = [
    ("fd", "/proc/self/fd"),
    ("stdin", "/proc/self/fd/0"),
    ("stdout", "/proc/self/fd/1"),
    ("stderr", "/proc/self/fd/2"),
    ("ptmx", "pts/ptmx"),
];

fn links(dev: &Path) {
    for (name, target) in LINKS {
        let link = dev.join(name);
        if link.symlink_metadata().is_ok() {
            continue;
        }
        if let Err(error) = std::os::unix::fs::symlink(target, &link) {
            tracing::warn!(link = %link.display(), %error, "cannot make a link in /dev");
        }
    }
}

/// Mounts as `system` does, and whether it did.
fn system(source: &CStr, at: &str, kind: &CStr, flags: libc::c_ulong, data: &CStr) -> bool {
    let attempt = place(Path::new(at)).and_then(|at| classic(source, &at, kind, flags, data));
    if let Err(error) = &attempt {
        tracing::warn!(at, %error, "cannot mount");
    }
    attempt.is_ok()
}

/// What [`memory_over`] copied: how much could not be, and whether the place
/// was off the boot disk, so nothing of it was read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Copied {
    left: usize,
    off_the_disk: bool,
}

/// The owner and mode a place in memory has, root's with `mode`, when the
/// boot disk has no directory there to give it its own: init then makes one
/// there so, which every later boot finds. `left` is the mode a start of an
/// earlier release left such a directory with, where that differs: one
/// found root's, empty and with that mode is taken as so left, and given
/// `mode` on the disk.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Usual {
    mode: u32,
    left: Option<u32>,
}

/// /run root's alone to write: what an earlier start left it with too.
const RUN_USUAL: Usual = Usual {
    mode: 0o755,
    left: None,
};
/// /tmp anyone's, each name there its maker's; an earlier start left a
/// /tmp it made root's with 755, which no image is known to ship.
const TMP_USUAL: Usual = Usual {
    mode: 0o1777,
    left: Some(0o755),
};

/// What [`memory_over`] did at a place.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Memory {
    /// The boot disk has a link there: it is left as it is, as a container
    /// runtime leaves it, and nothing is mounted or copied.
    Linked,
    /// A place in memory was made there, with what of the disk's it copied.
    Made(Copied),
}

/// Mounts a tmpfs at `at`, as [`system`] does, with what the boot disk has
/// there copied into it, each with its owner and mode, as a container runtime
/// gives an image's own files: the place is in memory alone, and what the
/// machine writes there never reaches the disk. The disk's own directory is
/// opened before the tmpfs covers it, and read through that descriptor. A
/// place the disk has as a link is left as it is, and said once: a mount
/// there would land wherever the link leads. The place itself has the owner
/// and mode of the disk's directory, or root's with `usual` where the disk
/// has none there (or one off the disk, which is not read).
fn memory_over(root: &Path, at: &Path, usual: Usual) -> Memory {
    if let Ok(link) = std::fs::read_link(at) {
        tracing::warn!(
            at = %at.display(),
            to = ?link,
            "the image has a link here, and it is left as it is: no place in memory is made there and nothing is copied"
        );
        return Memory::Linked;
    }
    Memory::Made(made_over(root, at, usual))
}

fn made_over(root: &Path, at: &Path, usual: Usual) -> Copied {
    let made = made_on_the_disk(at, usual);
    // A place the start made, at this boot or an earlier one, is not the
    // image's: the place in memory has the usual owner and mode whatever the
    // disk's directory came to have, a disk that cannot be changed among them.
    let mut the_start_s = made.is_some();
    let below = made.or_else(|| File::open(at).ok());
    let mut copied = Copied {
        left: 0,
        off_the_disk: false,
    };
    let Some(path) = at.to_str() else {
        return copied;
    };
    // Only what is on the boot disk itself is copied, as `cp -x` would: a
    // place the image links to another file system (/proc, /sys, /dev are
    // mounted by now) is never read.
    let disk = std::fs::metadata(root).map(|found| found.dev()).ok();
    let below = below.filter(|below| {
        let on_the_disk = below.metadata().ok().map(|found| found.dev()) == disk;
        copied.off_the_disk = !on_the_disk;
        on_the_disk
    });
    if let Some(below) = &below {
        the_start_s |= left_by_an_earlier_start(below, path, usual);
    }
    // Mounted closed, root's alone, and opened to what the image gives it
    // by [`owned_as`]: a place that cannot be given it stays closed.
    let mounted = system(c"tmpfs", path, c"tmpfs", 0, c"mode=0700");
    if copied.off_the_disk {
        tracing::warn!(
            at = path,
            "what the image has here is not copied into the machine: the place is not on its boot disk"
        );
    }
    // The copy goes into the tmpfs alone, through a descriptor of it opened
    // after the mount: none when the mount failed and the place is still the
    // disk's own directory.
    let placed = File::open(at).ok().filter(|_| mounted);
    if let Some(placed) = &placed {
        let own = below
            .as_ref()
            .filter(|_| !the_start_s)
            .and_then(|below| below.metadata().ok())
            .map_or((0, 0, usual.mode), |found| {
                (found.uid(), found.gid(), found.mode() & 0o7777)
            });
        if let Err(error) = owned_as(placed, own) {
            tracing::warn!(
                at = path,
                %error,
                "the place in memory does not have the owner and mode the image gives it"
            );
        }
    }
    if let (Some(below), Some(disk)) = (below, disk) {
        let Some(left) = placed.and_then(|placed| copy_into(&below, &placed, disk)) else {
            tracing::warn!(
                at = path,
                "what the image has here is not copied into the machine: no place in memory was made there"
            );
            copied.left = 1;
            return copied;
        };
        copied.left = left;
        if copied.left > 0 {
            tracing::warn!(
                at = path,
                left = copied.left,
                "what the image has here is not all in the machine: some of it could not be copied, was too deep, or is on another file system"
            );
        }
    }
    copied
}

/// Makes the directory `at` on the boot disk where the disk has nothing
/// there, root's with the usual mode past init's umask, and opens it: a
/// place the machine's own start made is not the image's, and every boot
/// finds it as the first did. None when the disk has something there.
fn made_on_the_disk(at: &Path, usual: Usual) -> Option<File> {
    match std::fs::symlink_metadata(at) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        _ => return None,
    }
    let made = std::fs::create_dir(at).and_then(|()| File::open(at));
    let made = match made {
        Ok(made) => made,
        Err(error) => {
            tracing::warn!(at = %at.display(), %error, "cannot make the place on the boot disk");
            return None;
        }
    };
    let owned = std::os::unix::fs::fchown(&made, Some(0), Some(0)).and_then(|()| {
        made.set_permissions(std::os::unix::fs::PermissionsExt::from_mode(usual.mode))
    });
    if let Err(error) = owned {
        tracing::warn!(at = %at.display(), %error, "the place made on the boot disk does not have the usual owner and mode");
    }
    Some(made)
}

/// Gives `below`, the disk's own directory at a place, the usual mode when
/// it is as a start of an earlier release left it, root's, empty and with
/// `usual.left`, and says so once: the next boot finds it so already.
/// Whether it was so left, whether or not the disk could be changed.
fn left_by_an_earlier_start(below: &File, at: &str, usual: Usual) -> bool {
    use std::os::unix::fs::PermissionsExt;
    let Some(left) = usual.left else {
        return false;
    };
    let Ok(found) = below.metadata() else {
        return false;
    };
    let as_left =
        found.is_dir() && (found.uid(), found.gid(), found.mode() & 0o7777) == (0, 0, left);
    let empty = || {
        std::fs::read_dir(format!("/proc/self/fd/{}", below.as_raw_fd()))
            .is_ok_and(|mut entries| entries.next().is_none())
    };
    if !(as_left && empty()) {
        return false;
    }
    match below.set_permissions(std::fs::Permissions::from_mode(usual.mode)) {
        Ok(()) => tracing::warn!(
            at,
            "the boot disk has here what a start of an earlier release left, empty and root's with mode 755: it is given the usual mode, 1777, on the disk"
        ),
        Err(error) => tracing::warn!(
            at,
            %error,
            "the boot disk has here what a start of an earlier release left, and it cannot be given the usual mode on the disk: the place in memory has it"
        ),
    }
    true
}

/// Gives `placed`, the tmpfs just mounted, the owner and then the mode
/// `own` says, through its descriptor: the owner first, since a change of
/// owner may clear a mode's set-id bits. Nothing when `placed` is no tmpfs.
fn owned_as(placed: &File, (uid, gid, mode): (u32, u32, u32)) -> io::Result<()> {
    #[cfg(test)]
    if memory::REFUSED.get() {
        return Err(io::Error::from_raw_os_error(libc::EPERM));
    }
    let tmpfs = nix::sys::statfs::fstatfs(placed)
        .is_ok_and(|found| found.filesystem_type() == nix::sys::statfs::TMPFS_MAGIC);
    if !tmpfs {
        return Ok(());
    }
    std::os::unix::fs::fchown(placed, Some(uid), Some(gid))?;
    placed.set_permissions(std::os::unix::fs::PermissionsExt::from_mode(mode))
}

/// How deep the walk goes below a place in memory.
const MOST_DEPTH: usize = 256;

/// Copies what `below` holds into `placed`, the tmpfs just mounted over it:
/// how many could not be copied; none when `placed` is no tmpfs of its own.
fn copy_into(below: &File, placed: &File, disk: u64) -> Option<usize> {
    let tmpfs = nix::sys::statfs::fstatfs(placed)
        .is_ok_and(|found| found.filesystem_type() == nix::sys::statfs::TMPFS_MAGIC);
    let apart = match (below.metadata(), placed.metadata()) {
        (Ok(below), Ok(placed)) => below.dev() != placed.dev(),
        _ => false,
    };
    if !(tmpfs && apart) {
        return None;
    }
    let (from, to) = (
        PathBuf::from(format!("/proc/self/fd/{}", below.as_raw_fd())),
        PathBuf::from(format!("/proc/self/fd/{}", placed.as_raw_fd())),
    );
    Some(copied_up(&from, &to, disk))
}

/// Copies what is in `from` into `to`, never following a link and never
/// entering a directory off the file system `disk`, each with its owner and
/// mode: directories, files, links, pipes and devices; a socket is no file to
/// copy, and the names of one file stay one file. It walks with a stack of
/// its own, [`MOST_DEPTH`] deep at most. How many could not be copied.
fn copied_up(from: &Path, to: &Path, disk: u64) -> usize {
    use std::os::unix::fs::{FileTypeExt, PermissionsExt};
    let mut left = 0;
    let mut names: BTreeMap<(u64, u64), PathBuf> = BTreeMap::new();
    let mut pending = vec![(from.to_path_buf(), to.to_path_buf(), 0)];
    while let Some((from, to, depth)) = pending.pop() {
        let Ok(entries) = std::fs::read_dir(&from) else {
            left += 1;
            continue;
        };
        for entry in entries.flatten() {
            let (source, target) = (entry.path(), to.join(entry.file_name()));
            let Ok(found) = std::fs::symlink_metadata(&source) else {
                left += 1;
                continue;
            };
            let kind = found.file_type();
            if kind.is_dir() && (found.dev() != disk || depth == MOST_DEPTH) {
                left += 1;
                continue;
            }
            if kind.is_file() && found.nlink() > 1 {
                if let Some(first) = names.get(&(found.dev(), found.ino())) {
                    if std::fs::hard_link(first, &target).is_err() {
                        left += 1;
                    }
                    continue;
                }
                names.insert((found.dev(), found.ino()), target.clone());
            }
            let made = if kind.is_dir() {
                std::fs::create_dir(&target).map(|()| {
                    pending.push((source.clone(), target.clone(), depth + 1));
                })
            } else if kind.is_file() {
                std::fs::copy(&source, &target).map(|_| ())
            } else if kind.is_symlink() {
                std::fs::read_link(&source)
                    .and_then(|link| std::os::unix::fs::symlink(link, &target))
            } else if kind.is_fifo() || kind.is_char_device() || kind.is_block_device() {
                let name = CString::new(target.as_os_str().as_bytes()).map_err(io::Error::other);
                name.and_then(|name| {
                    // SAFETY: mknod with a C string and plain numbers.
                    match unsafe { libc::mknod(name.as_ptr(), found.mode(), found.rdev()) } {
                        0 => Ok(()),
                        _ => Err(io::Error::last_os_error()),
                    }
                })
            } else {
                continue;
            };
            let owned = made.and_then(|()| {
                std::os::unix::fs::lchown(&target, Some(found.uid()), Some(found.gid()))
            });
            let kept = owned.and_then(|()| match kind.is_symlink() {
                true => Ok(()),
                false => std::fs::set_permissions(
                    &target,
                    std::fs::Permissions::from_mode(found.mode() & 0o7777),
                ),
            });
            if let Err(error) = kept {
                tracing::debug!(at = %target.display(), %error, "not copied into the place in memory");
                left += 1;
            }
        }
    }
    left
}

pub fn drop_into_image(devices: &Devices) -> io::Result<()> {
    let (boot, disk) = devices.mount(BOOT)?;
    let assets = mount::clone_tree(c"/")?;
    mount::attach(boot.as_fd(), c"/")?;
    // SAFETY: fchdir to the boot disk's mount, then chroot into it.
    unsafe {
        if libc::fchdir(boot.as_raw_fd()) < 0
            || libc::chroot(c".".as_ptr()) < 0
            || libc::chdir(c"/".as_ptr()) < 0
        {
            return Err(io::Error::last_os_error());
        }
    }
    devices.grow(&disk, Path::new("/"));
    let nosuid = libc::MS_NOSUID | libc::MS_NODEV | libc::MS_NOEXEC;
    system(c"proc", "/proc", c"proc", 0, c"");
    system(c"sysfs", "/sys", c"sysfs", 0, c"");
    system(c"devtmpfs", "/dev", c"devtmpfs", 0, c"");
    system(
        c"devpts",
        "/dev/pts",
        c"devpts",
        0,
        c"newinstance,ptmxmode=0666,mode=0620,gid=5",
    );
    system(
        c"tmpfs",
        "/dev/shm",
        c"tmpfs",
        nosuid,
        c"mode=1777,size=50%",
    );
    system(c"mqueue", "/dev/mqueue", c"mqueue", nosuid, c"");
    links(Path::new("/dev"));
    memory_over(Path::new("/"), Path::new("/run"), RUN_USUAL);
    memory_over(Path::new("/"), Path::new("/tmp"), TMP_USUAL);
    place(Path::new("/virtax"))?;
    mount::attach(assets.as_fd(), ASSETS)?;
    classic(c"", c"/", c"", libc::MS_REC | libc::MS_SHARED, c"")?;
    classic(c"", c"/proc", c"", libc::MS_PRIVATE, c"")?;
    Ok(())
}

/// Mounts the disk named `block` at `at`, answering its mark. No
/// descriptor of the mount is kept: any one holds it, and root inside the
/// machine could then not unmount it.
pub fn mount_at(devices: &Devices, block: &str, at: &Path) -> io::Result<Mark> {
    let (mounted, disk) = devices.mount(block)?;
    let number = {
        let name = CString::new(disk.device.as_str())
            .map_err(|_| other(format!("{} is not a name", disk.device)))?;
        File::from(mount::open_at(devices.dev.as_fd(), &name, libc::O_PATH)?)
            .metadata()?
            .rdev()
    };
    let id = mounted_in(&machine_root()?, mounted, at)?;
    devices.grow(&disk, at);
    Ok(Mark { id, disk: number })
}

/// Attaches the detached mount `mounted` at `at` ([`attach_in`]) and closes
/// its descriptor, so that nothing of init holds the mount.
fn mounted_in(root: &OwnedFd, mounted: OwnedFd, at: &Path) -> io::Result<u64> {
    attach_in(root, mounted.as_fd(), at)
}

/// Attaches `mounted` at `at`, from `root`, by the way [`spot`] trusts, and
/// answers the unique id of the mount it is there.
fn attach_in(root: &OwnedFd, mounted: BorrowedFd<'_>, at: &Path) -> io::Result<u64> {
    let (holding, name) = spot(root, at, true)?;
    mount::attach_at(mounted, holding.as_fd(), &name)?;
    let Some(id) = id_at(&holding, &name) else {
        // Attached but not to be found: taken off again, so that neither the
        // machine nor a next begin finds it mounted with no mark.
        let _ = detach_in(root, at, None);
        return Err(other(format!(
            "the disk mounted at {} cannot be found there",
            at.display()
        )));
    };
    Ok(id)
}

#[derive(Debug)]
pub enum Unmounted {
    Gone,
    ReadOnly,
}

#[derive(Debug, thiserror::Error)]
pub enum Unmounting {
    #[error("the disk at {0} is in use inside the machine")]
    Busy(String),
    #[error(transparent)]
    Io(#[from] io::Error),
}

/// The mount `name` in `holding` reaches, opened with no link followed and
/// checked to be `mark`'s: what is synced and made read-only is that one.
fn opened(holding: &OwnedFd, name: &CStr, mark: Option<u64>) -> io::Result<OwnedFd> {
    let mounted = mount::open_at(
        holding.as_fd(),
        name,
        libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW,
    )?;
    if let Some(id) = mark
        && fd_id(&mounted) != Some(id)
    {
        return Err(other("the mount there is not the one init made".into()));
    }
    Ok(mounted)
}

/// Writes out the file system an open descriptor is on.
fn synced(mounted: BorrowedFd<'_>) -> io::Result<()> {
    // SAFETY: syncfs takes an open descriptor on the file system.
    match unsafe { libc::syncfs(mounted.as_raw_fd()) } {
        0 => Ok(()),
        _ => Err(io::Error::last_os_error()),
    }
}

/// Makes the file system of the mount `mounted` is on read-only, through
/// that descriptor: no path is looked up.
fn read_only(mounted: BorrowedFd<'_>) -> io::Result<()> {
    mount::Context::pick(mounted)?.flag("ro")?.reconfigure()
}

/// What became of the mount `mark` names once its path's name was let go:
/// gone, or, still there, what went was something put over it meanwhile.
fn went(at: &Path, mark: Option<u64>) -> io::Result<()> {
    match mark {
        Some(id) if there(id)? => Err(other(format!(
            "what was let go at {} was a mount put over the disk meanwhile; the disk is still mounted",
            at.display()
        ))),
        _ => Ok(()),
    }
}

/// The unique id of the mount an open descriptor is on.
fn fd_id(opened: &OwnedFd) -> Option<u64> {
    // SAFETY: statx writes into a zeroed statx that lives across the call.
    let mut seen: libc::statx = unsafe { std::mem::zeroed() };
    // SAFETY: statx of the descriptor itself (AT_EMPTY_PATH) into an out struct of the right type.
    let done = unsafe {
        libc::statx(
            opened.as_raw_fd(),
            c"".as_ptr(),
            libc::AT_EMPTY_PATH,
            STATX_MNT_ID_UNIQUE,
            &raw mut seen,
        )
    };
    (done == 0 && seen.stx_mask & STATX_MNT_ID_UNIQUE != 0).then_some(seen.stx_mnt_id)
}

/// Lets go of the disk at `at`: unmounted, or, while something inside the
/// machine holds it, made read-only and taken out of the tree. With `mark`,
/// only the mount init made there ([`at_spot`]).
pub fn unmount(at: &Path, mark: Option<u64>) -> Result<Unmounted, Unmounting> {
    unmount_in(&machine_root()?, at, mark)
}

fn unmount_in(root: &OwnedFd, at: &Path, mark: Option<u64>) -> Result<Unmounted, Unmounting> {
    at_spot(root, at, mark, |holding, name| {
        synced(opened(holding, name, mark)?.as_fd())?;
        match nix::mount::umount2(name, nix::mount::MntFlags::UMOUNT_NOFOLLOW) {
            Ok(()) => {
                went(at, mark)?;
                Ok(Unmounted::Gone)
            }
            Err(nix::errno::Errno::EBUSY) => {
                {
                    let mounted = opened(holding, name, mark)?;
                    if read_only(mounted.as_fd()).is_err() {
                        return Err(Unmounting::Busy(at.display().to_string()));
                    }
                    synced(mounted.as_fd())?;
                }
                nix::mount::umount2(
                    name,
                    nix::mount::MntFlags::MNT_DETACH | nix::mount::MntFlags::UMOUNT_NOFOLLOW,
                )
                .map_err(io::Error::from)?;
                went(at, mark)?;
                Ok(Unmounted::ReadOnly)
            }
            Err(error) => Err(Unmounting::Io(io::Error::from(error))),
        }
    })
}

/// Takes the mount at `at` out of the tree at once, with nothing synced: for
/// a disk that has left the machine, whose file system can write nothing.
/// With `mark`, only the mount init made there.
pub fn detach(at: &Path, mark: Option<u64>) -> io::Result<()> {
    detach_in(&machine_root()?, at, mark)
}

fn detach_in(root: &OwnedFd, at: &Path, mark: Option<u64>) -> io::Result<()> {
    at_spot(root, at, mark, |_, name| {
        nix::mount::umount2(
            name,
            nix::mount::MntFlags::MNT_DETACH | nix::mount::MntFlags::UMOUNT_NOFOLLOW,
        )
        .map_err(io::Error::from)?;
        went(at, mark)
    })
}

/// What init knows of a disk it mounted: the mount's unique id (64 bits,
/// never given to another mount, unlike mountinfo's first field, which the
/// kernel gives again to the next mount once one goes) and the device number
/// of the disk it was mounted from, so that it can tell later whether that
/// very mount is still there and whether the disk has left, whatever else is
/// mounted at the path or anywhere.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Mark {
    pub id: u64,
    pub disk: u64,
}

const STATX_MNT_ID_UNIQUE: u32 = 0x4000;
const SYS_STATMOUNT: libc::c_long = 457;
const STATMOUNT_SB_BASIC: u64 = 1;

/// The unique id of the mount a disk's path `at` reaches, by the way
/// [`spot`] trusts: None when nothing is there, and the way's own words
/// when it cannot be trusted.
pub fn top(at: &Path) -> io::Result<Option<u64>> {
    top_in(&machine_root()?, at)
}

fn top_in(root: &OwnedFd, at: &Path) -> io::Result<Option<u64>> {
    if at == Path::new("/") {
        return Ok(fd_id(root));
    }
    match spot(root, at, false) {
        Ok((holding, name)) => Ok(id_at(&holding, &name)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

/// The request statmount(2) takes (struct mnt_id_req, as first published).
#[repr(C)]
struct MountRequest {
    size: u32,
    spare: u32,
    id: u64,
    want: u64,
}

/// Whether the mount whose unique id is `id` is still in this mount
/// namespace: statmount(2) finds it, or answers ENOENT.
pub fn there(id: u64) -> io::Result<bool> {
    let request = MountRequest {
        size: std::mem::size_of::<MountRequest>() as u32,
        spare: 0,
        id,
        want: STATMOUNT_SB_BASIC,
    };
    let mut answer = [0u64; 512];
    // SAFETY: statmount reads the request and writes at most the answer's
    // size into it; both live across the call.
    let done = unsafe {
        libc::syscall(
            SYS_STATMOUNT,
            &raw const request,
            answer.as_mut_ptr(),
            std::mem::size_of_val(&answer),
            0,
        )
    };
    match done {
        0 => Ok(true),
        _ => match io::Error::last_os_error() {
            error if error.raw_os_error() == Some(libc::ENOENT) => Ok(false),
            error => Err(error),
        },
    }
}

impl Devices {
    /// The device number of the disk named `block` now, or None when the
    /// machine has no such disk.
    pub fn number(&self, block: &str) -> Option<u64> {
        let device = self.device(block).ok()?;
        let name = CString::new(device).ok()?;
        let file = File::from(mount::open_at(self.dev.as_fd(), &name, libc::O_PATH).ok()?);
        Some(file.metadata().ok()?.rdev())
    }
}

/// Makes the disk at `at` read-only, the boot disk at "/" among them; with
/// `mark`, only the mount init made there.
pub fn let_go(at: &Path, mark: Option<u64>) -> io::Result<()> {
    let_go_in(&machine_root()?, at, mark)
}

fn let_go_in(root: &OwnedFd, at: &Path, mark: Option<u64>) -> io::Result<()> {
    if at == Path::new("/") {
        return read_only(root.as_fd());
    }
    at_spot(root, at, mark, |holding, name| {
        read_only(opened(holding, name, mark)?.as_fd())
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Off {
    PowerOff,
    Restart,
}

pub fn turn(off: Off) {
    let how = match off {
        Off::PowerOff => libc::RB_POWER_OFF,
        Off::Restart => libc::RB_AUTOBOOT,
    };
    // SAFETY: sync and reboot take no pointers; reboot only acts when this process is the machine's init.
    unsafe {
        libc::sync();
        if libc::getpid() == 1 {
            libc::reboot(how);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_mount_is_there_by_its_unique_id_and_one_never_made_is_not() {
        let root = top(Path::new("/"))
            .ok()
            .flatten()
            .expect("the root's mount has a unique id");
        assert!(there(root).expect("statmount answers"));
        assert!(!there(u64::MAX - 1).expect("statmount answers"));
    }

    fn superblock(blocks: u64, log: u32, wide: bool) -> Vec<u8> {
        let mut superblock = vec![0u8; SUPERBLOCK];
        superblock[0x38..0x3a].copy_from_slice(&[0x53, 0xef]);
        superblock[0x18..0x1c].copy_from_slice(&log.to_le_bytes());
        superblock[0x04..0x08].copy_from_slice(&((blocks & 0xffff_ffff) as u32).to_le_bytes());
        if wide {
            superblock[0x60..0x64].copy_from_slice(&0x80u32.to_le_bytes());
            superblock[0x150..0x154].copy_from_slice(&((blocks >> 32) as u32).to_le_bytes());
        }
        superblock
    }

    #[test]
    fn a_file_system_smaller_than_its_disk_grows_to_fill_it() {
        let four_k = superblock(65_536, 2, true);
        assert_eq!(growth(&four_k, 1 << 30), Some((65_536, 262_144)));
    }

    #[test]
    fn a_file_system_that_fills_its_disk_does_not_grow() {
        let four_k = superblock(262_144, 2, false);
        assert_eq!(growth(&four_k, 1 << 30), None);
    }

    #[test]
    fn what_is_not_ext4_does_not_grow() {
        assert_eq!(growth(&[0u8; SUPERBLOCK], 1 << 30), None);
    }

    #[test]
    fn a_disk_that_cannot_grow_is_told_of_once_until_it_grows_again() {
        let mut failing = Failing::default();
        assert!(failing.first("data"));
        assert!(!failing.first("data"));
        assert!(failing.first("boot"));
        failing.over("data");
        assert!(failing.first("data"));
        failing.keep(&[Mounted::boot()]);
        assert!(failing.first("data"));
        assert!(!failing.first("boot"));
    }

    #[test]
    fn a_disk_is_named_by_what_is_on_it() {
        let mut start = vec![0u8; 65_600 + 64];
        assert_eq!(Kind::of(&start), None);
        start[1080..1082].copy_from_slice(&[0x53, 0xef]);
        assert_eq!(Kind::of(&start), Some(Kind::Ext4));
    }
}

#[cfg(test)]
mod dev {
    use super::*;

    #[test]
    fn dev_gets_the_links_every_container_runtime_makes() {
        let dev = tempfile::tempdir().unwrap();
        std::fs::write(dev.path().join("ptmx"), b"").unwrap();
        links(dev.path());
        for (name, target) in [
            ("fd", "/proc/self/fd"),
            ("stdin", "/proc/self/fd/0"),
            ("stdout", "/proc/self/fd/1"),
            ("stderr", "/proc/self/fd/2"),
        ] {
            assert_eq!(
                std::fs::read_link(dev.path().join(name)).unwrap(),
                Path::new(target)
            );
        }
        assert!(
            dev.path()
                .join("ptmx")
                .symlink_metadata()
                .unwrap()
                .is_file()
        );
        links(dev.path());
    }
}

#[cfg(test)]
mod way {
    use std::os::unix::fs::PermissionsExt;

    use super::*;

    /// A machine's root of its own, a tmpfs that root (inside the namespace)
    /// mounted: only root can change it.
    fn machine() -> (tempfile::TempDir, OwnedFd) {
        let place = tempfile::tempdir().unwrap();
        nix::mount::mount(
            Some("tmpfs"),
            place.path(),
            Some("tmpfs"),
            nix::mount::MsFlags::empty(),
            Some("mode=0755"),
        )
        .expect("a tmpfs for the machine's root");
        let root = nix::fcntl::open(
            place.path(),
            nix::fcntl::OFlag::O_PATH | nix::fcntl::OFlag::O_DIRECTORY,
            nix::sys::stat::Mode::empty(),
        )
        .unwrap();
        (place, root)
    }

    /// A directory anyone can change.
    fn open_to_all(at: &Path) {
        std::fs::create_dir_all(at).unwrap();
        std::fs::set_permissions(at, std::fs::Permissions::from_mode(0o777)).unwrap();
    }

    fn disk() -> OwnedFd {
        mount::detached("tmpfs").expect("a file system standing for a disk")
    }

    #[test]
    #[ignore = "run inside a mount namespace of its own by disks_are_mounted_and_let_go_by_their_trusted_way_in_a_namespace_of_their_own"]
    fn inside_a_disk_is_mounted_at_its_path_and_through_no_link_someone_else_can_change() {
        crate::off_the_host::refuse_on_this_host(&[crate::off_the_host::Namespace::Mount]);
        let (place, root) = machine();
        open_to_all(&place.path().join("home/ada"));
        std::fs::create_dir(place.path().join("etc")).unwrap();
        std::os::unix::fs::symlink("../..", place.path().join("home/ada/top")).unwrap();
        let refused = attach_in(&root, disk().as_fd(), Path::new("/home/ada/top/etc"))
            .expect_err("the way cannot be trusted");
        assert!(
            refused.to_string().contains("cannot be trusted"),
            "{refused}"
        );
        assert_eq!(
            top_in(&root, Path::new("/etc")).unwrap(),
            fd_id(&root),
            "nothing is mounted where the link points"
        );

        std::fs::create_dir(place.path().join("srv")).unwrap();
        std::os::unix::fs::symlink("/mnt/data", place.path().join("srv/data")).unwrap();
        let id = attach_in(&root, disk().as_fd(), Path::new("/srv/data"))
            .expect("a link only root can change is followed");
        assert_eq!(top_in(&root, Path::new("/mnt/data")).unwrap(), Some(id));
        assert_eq!(top_in(&root, Path::new("/srv/data")).unwrap(), Some(id));

        let said = top_in(&root, Path::new("/home/ada/top/etc"))
            .expect_err("a way that cannot be trusted is said, not taken for nothing there")
            .to_string();
        assert!(said.contains("cannot be trusted"), "{said}");

        let_go_in(&root, Path::new("/srv/data"), Some(id)).expect("let go by its own mount");
        assert_eq!(
            std::fs::write(place.path().join("mnt/data/after"), b"x")
                .expect_err("read-only")
                .raw_os_error(),
            Some(libc::EROFS)
        );

        let relative = attach_in(&root, disk().as_fd(), Path::new("mnt/other"))
            .expect_err("a path not from / is no disk's");
        assert!(relative.to_string().contains("named from /"), "{relative}");
        assert!(!place.path().join("mnt/other").exists());
    }

    #[test]
    #[ignore = "run inside a mount namespace of its own by disks_are_mounted_and_let_go_by_their_trusted_way_in_a_namespace_of_their_own"]
    fn inside_only_the_mount_init_made_is_let_go_whatever_is_put_on_its_way() {
        crate::off_the_host::refuse_on_this_host(&[crate::off_the_host::Namespace::Mount]);
        let (place, root) = machine();
        let x = place.path().join("x");
        open_to_all(&x);
        let made = attach_in(&root, disk().as_fd(), Path::new("/x/y/disk")).unwrap();

        // Someone moves the way aside, with the disk's mount on it, and
        // puts another mount where it was.
        std::fs::rename(x.join("y"), x.join("z")).unwrap();
        let other = attach_in(&root, disk().as_fd(), Path::new("/x/y/disk")).unwrap();
        for refused in [
            unmount_in(&root, Path::new("/x/y/disk"), Some(made))
                .map(|_| ())
                .map_err(|error| error.to_string()),
            detach_in(&root, Path::new("/x/y/disk"), Some(made)).map_err(|error| error.to_string()),
        ] {
            let said = refused.expect_err("another mount is not let go");
            assert!(said.contains("not the one init made"), "{said}");
        }
        assert_eq!(top_in(&root, Path::new("/x/y/disk")).unwrap(), Some(other));
        assert!(there(made).unwrap() && there(other).unwrap());

        // And then a link to that other mount, where the way was.
        std::fs::rename(x.join("y"), place.path().join("elsewhere")).unwrap();
        std::os::unix::fs::symlink("/elsewhere", x.join("y")).unwrap();
        let said = unmount_in(&root, Path::new("/x/y/disk"), Some(made))
            .map(|_| ())
            .expect_err("a link someone else can change is not followed")
            .to_string();
        assert!(said.contains("cannot be trusted"), "{said}");
        assert!(there(other).unwrap());

        assert!(matches!(
            unmount_in(&root, Path::new("/x/z/disk"), Some(made)),
            Ok(Unmounted::Gone)
        ));
        assert!(!there(made).unwrap());
        assert!(there(other).unwrap());
        let said = went(Path::new("/elsewhere/disk"), Some(other))
            .expect_err("a mount still there was not let go")
            .to_string();
        assert!(said.contains("still mounted"), "{said}");
        went(Path::new("/x/z/disk"), Some(made)).expect("a mount gone is gone");
    }

    #[test]
    #[ignore = "run inside a mount namespace of its own by disks_are_mounted_and_let_go_by_their_trusted_way_in_a_namespace_of_their_own"]
    fn inside_a_disk_init_mounted_can_be_unmounted_by_root_inside_the_machine() {
        crate::off_the_host::refuse_on_this_host(&[crate::off_the_host::Namespace::Mount]);
        let (place, root) = machine();
        mounted_in(&root, disk(), Path::new("/data")).unwrap();
        nix::mount::umount2(&place.path().join("data"), nix::mount::MntFlags::empty())
            .expect("nothing of init holds the mount");
    }

    #[test]
    fn disks_are_mounted_and_let_go_by_their_trusted_way_in_a_namespace_of_their_own() {
        let mut child =
            crate::off_the_host::command("unshare", &[crate::off_the_host::Namespace::Mount])
                .args(["--map-root-user", "--mount"])
                .arg(std::env::current_exe().expect("the test's own program"))
                .args(["disks::way::inside_", "--ignored"])
                .stdout(std::process::Stdio::piped())
                .spawn()
                .expect("unshare runs");
        let mut said = String::new();
        std::io::Read::read_to_string(
            child.stdout.as_mut().expect("the child's output"),
            &mut said,
        )
        .expect("the child's output is read");
        let _ = child.wait();
        assert!(
            said.contains("test result: ok. 3 passed") && !said.contains("FAILED"),
            "{said}"
        );
    }

    /// A disk mounted by its name leaves init's working directory where it
    /// was, mounted or not.
    #[test]
    fn a_disk_mounted_by_its_name_leaves_inits_working_directory_as_it_was() {
        let before = std::env::current_dir().unwrap();
        let devices = tempfile::tempdir().unwrap();
        let dev = nix::fcntl::open(
            devices.path(),
            nix::fcntl::OFlag::O_PATH | nix::fcntl::OFlag::O_DIRECTORY,
            nix::sys::stat::Mode::empty(),
        )
        .unwrap();
        let _ = by_name("vdz", dev.as_fd(), Kind::Ext4);
        assert_eq!(std::env::current_dir().unwrap(), before);
    }
}

#[cfg(test)]
mod memory {
    use std::cell::Cell;
    use std::os::unix::fs::{FileTypeExt, PermissionsExt};

    use super::*;

    thread_local! {
        /// Whether [`owned_as`] refuses, on this thread alone: a place in
        /// memory that cannot be given its owner and mode.
        pub(super) static REFUSED: Cell<bool> = const { Cell::new(false) };
    }

    /// What an image's directory holds: a directory, a file, a link and a
    /// pipe, each with its own mode.
    fn image_s(at: &Path) {
        std::fs::create_dir_all(at.join("sshd/inner")).unwrap();
        std::fs::set_permissions(at.join("sshd"), std::fs::Permissions::from_mode(0o711)).unwrap();
        std::fs::write(at.join("sshd/inner/kept"), b"kept").unwrap();
        std::fs::set_permissions(
            at.join("sshd/inner/kept"),
            std::fs::Permissions::from_mode(0o640),
        )
        .unwrap();
        std::os::unix::fs::symlink("sshd", at.join("link")).unwrap();
        nix::unistd::mkfifo(
            &at.join("fifo"),
            nix::sys::stat::Mode::from_bits_truncate(0o620),
        )
        .unwrap();
        std::fs::set_permissions(at.join("fifo"), std::fs::Permissions::from_mode(0o620)).unwrap();
    }

    fn mode(path: &Path) -> u32 {
        std::fs::symlink_metadata(path)
            .unwrap()
            .permissions()
            .mode()
            & 0o7777
    }

    /// What an image has where the machine is given a place in memory (/run,
    /// /tmp) is there in it, each with its mode: the place is a tmpfs over
    /// it, and the disk is left as it was.
    #[test]
    #[ignore = "run inside a mount namespace of its own by what_an_image_has_under_a_place_in_memory_is_in_it_in_a_namespace_of_its_own"]
    fn inside_what_an_image_has_under_a_place_in_memory_is_in_it() {
        crate::off_the_host::refuse_on_this_host(&[crate::off_the_host::Namespace::Mount]);
        let disk = tempfile::tempdir().unwrap();
        let run = disk.path().join("run");
        image_s(&run);
        std::fs::set_permissions(&run, std::fs::Permissions::from_mode(0o750)).unwrap();
        memory_over(disk.path(), &run, RUN_USUAL);
        assert_eq!(
            nix::sys::statfs::statfs(&run).unwrap().filesystem_type(),
            nix::sys::statfs::TMPFS_MAGIC,
            "a place in memory"
        );
        assert_eq!(mode(&run), 0o750, "the place itself has the disk's mode");
        assert_eq!(mode(&run.join("sshd")), 0o711);
        assert_eq!(std::fs::read(run.join("sshd/inner/kept")).unwrap(), b"kept");
        assert_eq!(mode(&run.join("sshd/inner/kept")), 0o640);
        assert_eq!(
            std::fs::read_link(run.join("link")).unwrap(),
            Path::new("sshd")
        );
        assert!(
            std::fs::symlink_metadata(run.join("fifo"))
                .unwrap()
                .file_type()
                .is_fifo()
        );
        assert_eq!(mode(&run.join("fifo")), 0o620);
        std::fs::write(run.join("written"), b"in memory").unwrap();
        nix::mount::umount2(&run, nix::mount::MntFlags::empty()).unwrap();
        assert!(!run.join("written").exists(), "the disk is left as it was");
        assert_eq!(std::fs::read(run.join("sshd/inner/kept")).unwrap(), b"kept");
    }

    #[test]
    fn what_an_image_has_under_a_place_in_memory_is_in_it_in_a_namespace_of_its_own() {
        let mut child =
            crate::off_the_host::command("unshare", &[crate::off_the_host::Namespace::Mount])
                .args(["--map-root-user", "--mount"])
                .arg(std::env::current_exe().expect("the test's own program"))
                .args([
                    "disks::memory::inside_",
                    "--skip",
                    "inside_its_owners",
                    "--ignored",
                ])
                .stdout(std::process::Stdio::piped())
                .spawn()
                .expect("unshare runs");
        let mut said = String::new();
        std::io::Read::read_to_string(
            child.stdout.as_mut().expect("the child's output"),
            &mut said,
        )
        .expect("the child's output is read");
        // Past the test's capture of its output, so that a pass that did not
        // run whole is said in the run's own output.
        for lacking in said.lines().filter(|line| line.starts_with("LACKING ")) {
            drop(std::io::Write::write_all(
                &mut std::io::stderr(),
                format!("{lacking}\n").as_bytes(),
            ));
        }
        let _ = child.wait();
        assert!(
            said.contains("test result: ok. 10 passed") && !said.contains("FAILED"),
            "{said}"
        );
    }

    /// Each copied thing keeps its owner, and a device its numbers: a
    /// directory an image made for a daemon's user stays that user's.
    #[test]
    #[ignore = "run inside a mount namespace of its own by as_root_what_an_image_has_under_a_place_in_memory_keeps_its_owners"]
    fn inside_its_owners_are_kept_under_a_place_in_memory() {
        use std::os::unix::fs::MetadataExt;
        crate::off_the_host::refuse_on_this_host(&[crate::off_the_host::Namespace::Mount]);
        let disk = tempfile::tempdir().unwrap();
        let run = disk.path().join("run");
        image_s(&run);
        std::os::unix::fs::chown(&run, Some(1004), Some(1005)).unwrap();
        std::fs::set_permissions(&run, std::fs::Permissions::from_mode(0o750)).unwrap();
        std::os::unix::fs::chown(run.join("sshd"), Some(1001), Some(1002)).unwrap();
        std::os::unix::fs::lchown(run.join("link"), Some(1003), Some(1003)).unwrap();
        nix::sys::stat::mknod(
            &run.join("null"),
            nix::sys::stat::SFlag::S_IFCHR,
            nix::sys::stat::Mode::from_bits_truncate(0o666),
            nix::sys::stat::makedev(1, 3),
        )
        .unwrap();
        memory_over(disk.path(), &run, RUN_USUAL);
        let owner = |path: &str| {
            let found = std::fs::symlink_metadata(run.join(path)).unwrap();
            (found.uid(), found.gid())
        };
        assert_eq!(
            owner(""),
            (1004, 1005),
            "the place itself is the disk's user's"
        );
        assert_eq!(mode(&run), 0o750);
        let other = tempfile::tempdir().unwrap();
        let tmp = other.path().join("tmp");
        std::fs::create_dir(&tmp).unwrap();
        std::os::unix::fs::chown(&tmp, Some(1001), Some(1001)).unwrap();
        std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o755)).unwrap();
        memory_over(other.path(), &tmp, TMP_USUAL);
        assert_eq!(
            mode(&tmp),
            0o755,
            "an empty 755 /tmp of another user is the image's"
        );
        nix::mount::umount2(&tmp, nix::mount::MntFlags::empty()).unwrap();
        assert_eq!(mode(&tmp), 0o755);
        assert_eq!(owner("sshd"), (1001, 1002));
        assert_eq!(owner("link"), (1003, 1003));
        assert_eq!(
            std::fs::symlink_metadata(run.join("null")).unwrap().rdev(),
            nix::sys::stat::makedev(1, 3)
        );
        nix::mount::umount2(&run, nix::mount::MntFlags::empty()).unwrap();
    }

    #[test]
    #[ignore = "needs root: ./check runs it with sudo"]
    fn as_root_what_an_image_has_under_a_place_in_memory_keeps_its_owners() {
        let mut child =
            crate::off_the_host::command("unshare", &[crate::off_the_host::Namespace::Mount])
                .args(["--mount"])
                .arg(std::env::current_exe().expect("the test's own program"))
                .args(["disks::memory::inside_its_owners", "--ignored"])
                .stdout(std::process::Stdio::piped())
                .spawn()
                .expect("unshare runs");
        let mut said = String::new();
        std::io::Read::read_to_string(
            child.stdout.as_mut().expect("the child's output"),
            &mut said,
        )
        .expect("the child's output is read");
        let _ = child.wait();
        assert!(
            said.contains("test result: ok. 1 passed") && !said.contains("FAILED"),
            "{said}"
        );
    }

    /// A place the boot disk has nothing at is made, in memory, root's with
    /// the usual mode: /tmp anyone's to make names in, each name its maker's.
    #[test]
    #[ignore = "run inside a mount namespace of its own by what_an_image_has_under_a_place_in_memory_is_in_it_in_a_namespace_of_its_own"]
    fn inside_a_place_the_disk_lacks_is_root_s_with_the_usual_mode() {
        use std::os::unix::fs::MetadataExt;
        crate::off_the_host::refuse_on_this_host(&[crate::off_the_host::Namespace::Mount]);
        let disk = tempfile::tempdir().unwrap();
        let tmp = disk.path().join("tmp");
        assert!(matches!(
            memory_over(disk.path(), &tmp, TMP_USUAL),
            Memory::Made(Copied { left: 0, .. })
        ));
        assert_eq!(
            nix::sys::statfs::statfs(&tmp).unwrap().filesystem_type(),
            nix::sys::statfs::TMPFS_MAGIC
        );
        let found = std::fs::metadata(&tmp).unwrap();
        assert_eq!((found.uid(), found.gid(), mode(&tmp)), (0, 0, 0o1777));
        nix::mount::umount2(&tmp, nix::mount::MntFlags::empty()).unwrap();
        let made = std::fs::metadata(&tmp).unwrap();
        assert_eq!(
            (made.uid(), made.gid(), mode(&tmp)),
            (0, 0, 0o1777),
            "the disk's own, made by the start, has the usual owner and mode"
        );
        memory_over(disk.path(), &tmp, TMP_USUAL);
        assert_eq!(mode(&tmp), 0o1777, "and the next boot finds it so");
    }

    /// A /tmp the boot disk has root's, empty and 755, as a start of an
    /// earlier release left it, is given 1777 on the disk and in memory; one
    /// that holds anything keeps 755, and /run's 755 is its usual mode.
    #[test]
    #[ignore = "run inside a mount namespace of its own by what_an_image_has_under_a_place_in_memory_is_in_it_in_a_namespace_of_its_own"]
    fn inside_a_tmp_an_earlier_start_left_is_given_the_usual_mode_and_no_other() {
        crate::off_the_host::refuse_on_this_host(&[crate::off_the_host::Namespace::Mount]);
        let disk = tempfile::tempdir().unwrap();
        let (tmp, run) = (disk.path().join("tmp"), disk.path().join("run"));
        for place in [&tmp, &run] {
            std::fs::create_dir(place).unwrap();
            std::fs::set_permissions(place, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        memory_over(disk.path(), &tmp, TMP_USUAL);
        memory_over(disk.path(), &run, RUN_USUAL);
        assert_eq!((mode(&tmp), mode(&run)), (0o1777, 0o755), "in memory");
        for place in [&tmp, &run] {
            nix::mount::umount2(place, nix::mount::MntFlags::empty()).unwrap();
        }
        assert_eq!((mode(&tmp), mode(&run)), (0o1777, 0o755), "on the disk");

        let kept = tempfile::tempdir().unwrap();
        let tmp = kept.path().join("tmp");
        std::fs::create_dir(&tmp).unwrap();
        std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o755)).unwrap();
        std::fs::write(tmp.join("kept"), b"kept").unwrap();
        memory_over(kept.path(), &tmp, TMP_USUAL);
        assert_eq!(
            mode(&tmp),
            0o755,
            "a /tmp that holds anything is the image's"
        );
        nix::mount::umount2(&tmp, nix::mount::MntFlags::empty()).unwrap();
        assert_eq!(mode(&tmp), 0o755);
    }

    /// A /tmp an earlier start left on a boot disk that cannot be changed,
    /// root's, empty and 755, stays 755 on the disk, and the place in memory
    /// has the usual mode all the same: a user that is not root has a /tmp.
    #[test]
    #[ignore = "run inside a mount namespace of its own by what_an_image_has_under_a_place_in_memory_is_in_it_in_a_namespace_of_its_own"]
    fn inside_a_tmp_an_earlier_start_left_on_a_disk_that_cannot_be_changed_is_usual_in_memory() {
        use std::os::unix::fs::MetadataExt;
        crate::off_the_host::refuse_on_this_host(&[crate::off_the_host::Namespace::Mount]);
        let disk = tempfile::tempdir().unwrap();
        nix::mount::mount(
            Some("tmpfs"),
            disk.path(),
            Some("tmpfs"),
            nix::mount::MsFlags::empty(),
            Some("mode=0755"),
        )
        .unwrap();
        let tmp = disk.path().join("tmp");
        std::fs::create_dir(&tmp).unwrap();
        std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o755)).unwrap();
        nix::mount::mount(
            None::<&str>,
            disk.path(),
            None::<&str>,
            nix::mount::MsFlags::MS_REMOUNT | nix::mount::MsFlags::MS_RDONLY,
            None::<&str>,
        )
        .expect("the disk is made read-only");
        assert_eq!(
            File::open(&tmp)
                .unwrap()
                .set_permissions(std::fs::Permissions::from_mode(0o1777))
                .expect_err("the disk's directory cannot be changed")
                .raw_os_error(),
            Some(libc::EROFS)
        );
        let made = memory_over(disk.path(), &tmp, TMP_USUAL);
        assert!(
            matches!(made, Memory::Made(Copied { left: 0, .. })),
            "the start goes on: {made:?}"
        );
        assert_eq!(
            nix::sys::statfs::statfs(&tmp).unwrap().filesystem_type(),
            nix::sys::statfs::TMPFS_MAGIC
        );
        let found = std::fs::metadata(&tmp).unwrap();
        assert_eq!(
            (found.uid(), found.gid(), mode(&tmp)),
            (0, 0, 0o1777),
            "the place in memory has the usual owner and mode"
        );
        nix::mount::umount2(&tmp, nix::mount::MntFlags::empty()).unwrap();
        assert_eq!(mode(&tmp), 0o755, "the disk is as it was");
        nix::mount::umount2(disk.path(), nix::mount::MntFlags::empty()).unwrap();
    }

    /// A place that cannot be given the owner and mode the image gives it
    /// stays as it was mounted, root's alone with 0700, and the start goes
    /// on: it fails closed, never open to every user.
    #[test]
    #[ignore = "run inside a mount namespace of its own by what_an_image_has_under_a_place_in_memory_is_in_it_in_a_namespace_of_its_own"]
    fn inside_a_place_that_cannot_be_given_its_owner_and_mode_stays_closed() {
        use std::os::unix::fs::MetadataExt;
        crate::off_the_host::refuse_on_this_host(&[crate::off_the_host::Namespace::Mount]);
        let disk = tempfile::tempdir().unwrap();
        let run = disk.path().join("run");
        std::fs::create_dir(&run).unwrap();
        std::fs::set_permissions(&run, std::fs::Permissions::from_mode(0o755)).unwrap();
        std::fs::write(run.join("kept"), b"kept").unwrap();
        REFUSED.set(true);
        let made = memory_over(disk.path(), &run, RUN_USUAL);
        REFUSED.set(false);
        assert!(
            matches!(made, Memory::Made(Copied { left: 0, .. })),
            "the start goes on, and what the image has is copied: {made:?}"
        );
        assert_eq!(
            nix::sys::statfs::statfs(&run).unwrap().filesystem_type(),
            nix::sys::statfs::TMPFS_MAGIC
        );
        let found = std::fs::metadata(&run).unwrap();
        assert_eq!((found.uid(), found.gid(), mode(&run)), (0, 0, 0o700));
        assert_eq!(std::fs::read(run.join("kept")).unwrap(), b"kept");
    }

    /// A place that is another file system than the boot disk is not read:
    /// nothing of it is copied, the start goes on, and it is said.
    #[test]
    #[ignore = "run inside a mount namespace of its own by what_an_image_has_under_a_place_in_memory_is_in_it_in_a_namespace_of_its_own"]
    fn inside_a_place_off_the_boot_disk_is_not_read() {
        crate::off_the_host::refuse_on_this_host(&[crate::off_the_host::Namespace::Mount]);
        let disk = tempfile::tempdir().unwrap();
        let run = disk.path().join("run");
        std::fs::create_dir(&run).unwrap();
        nix::mount::mount(
            Some("tmpfs"),
            &run,
            Some("tmpfs"),
            nix::mount::MsFlags::empty(),
            None::<&str>,
        )
        .unwrap();
        std::fs::write(run.join("read"), b"never").unwrap();
        nix::unistd::mkfifo(
            &run.join("waits"),
            nix::sys::stat::Mode::from_bits_truncate(0o600),
        )
        .unwrap();
        let Memory::Made(copied) = memory_over(disk.path(), &run, RUN_USUAL) else {
            panic!("a directory, not a link");
        };
        assert!(copied.off_the_disk, "{copied:?}");
        assert!(!run.join("read").exists(), "nothing of it is copied");
    }

    /// A place the image has as a link is left as it is, wherever the link
    /// leads: to a directory on the disk, out of it, or nowhere. Nothing is
    /// mounted where it leads, nothing is copied, and nothing is made. An
    /// image whose /run pointed at /proc would have had init read every file
    /// there, /proc/kmsg for ever.
    #[test]
    #[ignore = "run inside a mount namespace of its own by what_an_image_has_under_a_place_in_memory_is_in_it_in_a_namespace_of_its_own"]
    fn inside_a_place_the_image_has_as_a_link_is_left_as_it_is() {
        use std::os::unix::fs::MetadataExt;
        crate::off_the_host::refuse_on_this_host(&[crate::off_the_host::Namespace::Mount]);
        let (disk, outside) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let on_the_disk = disk.path().join("var/tmp");
        std::fs::create_dir_all(&on_the_disk).unwrap();
        std::fs::write(on_the_disk.join("kept"), b"kept").unwrap();
        std::fs::write(outside.path().join("kept"), b"kept").unwrap();
        let nowhere = disk.path().join("nowhere");
        let tmp = disk.path().join("tmp");
        for (kind, to) in [
            ("on the disk", PathBuf::from("var/tmp")),
            ("out of the disk", outside.path().to_path_buf()),
            ("nowhere", nowhere.clone()),
        ] {
            let _ = std::fs::remove_file(&tmp);
            std::os::unix::fs::symlink(&to, &tmp).unwrap();
            let led = std::fs::metadata(&tmp).ok().map(|found| found.dev());
            assert_eq!(
                memory_over(disk.path(), &tmp, TMP_USUAL),
                Memory::Linked,
                "{kind}"
            );
            assert_eq!(std::fs::read_link(&tmp).unwrap(), to, "{kind}: the link");
            assert_eq!(
                std::fs::metadata(&tmp).ok().map(|found| found.dev()),
                led,
                "{kind}: nothing is mounted where it leads"
            );
        }
        assert!(
            !nowhere.exists(),
            "nothing is made where a link leads nowhere"
        );
        assert_eq!(std::fs::read(on_the_disk.join("kept")).unwrap(), b"kept");
        assert_eq!(std::fs::read(outside.path().join("kept")).unwrap(), b"kept");
    }

    /// A tree deeper than the walk goes is copied to its depth, and the rest
    /// is counted as left out: init's stack holds whatever the image has.
    #[test]
    #[ignore = "run inside a mount namespace of its own by what_an_image_has_under_a_place_in_memory_is_in_it_in_a_namespace_of_its_own"]
    fn inside_a_tree_deeper_than_the_walk_goes_is_copied_to_its_depth() {
        crate::off_the_host::refuse_on_this_host(&[crate::off_the_host::Namespace::Mount]);
        let disk = tempfile::tempdir().unwrap();
        let run = disk.path().join("run");
        let mut deep = run.clone();
        for _ in 0..MOST_DEPTH + 4 {
            deep.push("d");
        }
        std::fs::create_dir_all(&deep).unwrap();
        let copied = memory_over(disk.path(), &run, RUN_USUAL);
        assert!(
            matches!(copied, Memory::Made(Copied { left: 1, .. })),
            "{copied:?}"
        );
        let mut kept = run.clone();
        for _ in 0..MOST_DEPTH {
            kept.push("d");
        }
        assert!(kept.is_dir(), "copied to its depth");
        assert!(!kept.join("d").exists(), "and no deeper");
    }

    /// Names of one file are one file in the copy, as on the disk.
    #[test]
    #[ignore = "run inside a mount namespace of its own by what_an_image_has_under_a_place_in_memory_is_in_it_in_a_namespace_of_its_own"]
    fn inside_names_of_one_file_are_one_file_in_the_copy() {
        use std::os::unix::fs::MetadataExt;
        crate::off_the_host::refuse_on_this_host(&[crate::off_the_host::Namespace::Mount]);
        let disk = tempfile::tempdir().unwrap();
        let run = disk.path().join("run");
        std::fs::create_dir_all(run.join("a")).unwrap();
        std::fs::write(run.join("a/one"), b"shared").unwrap();
        std::fs::hard_link(run.join("a/one"), run.join("other")).unwrap();
        memory_over(disk.path(), &run, RUN_USUAL);
        let (one, other) = (
            std::fs::metadata(run.join("a/one")).unwrap(),
            std::fs::metadata(run.join("other")).unwrap(),
        );
        assert_eq!(one.ino(), other.ino());
        assert_eq!(one.nlink(), 2);
    }

    /// A copy is made into a tmpfs of its own alone: into the very place it
    /// copies from (a mount that failed leaves the disk's own directory
    /// there), and into a place that is apart but no tmpfs, nothing is
    /// copied and it is said. One case on a tmpfs, one on a disk, so that
    /// each of the two checks is held on its own; the disk's case is said
    /// skipped where the host has no directory on a disk to give it.
    #[test]
    #[ignore = "run inside a mount namespace of its own by what_an_image_has_under_a_place_in_memory_is_in_it_in_a_namespace_of_its_own"]
    fn inside_a_copy_goes_into_a_tmpfs_of_its_own_alone() {
        crate::off_the_host::refuse_on_this_host(&[crate::off_the_host::Namespace::Mount]);
        let memory = tempfile::tempdir().unwrap();
        nix::mount::mount(
            Some("tmpfs"),
            memory.path(),
            Some("tmpfs"),
            nix::mount::MsFlags::empty(),
            None::<&str>,
        )
        .unwrap();
        // A directory on a disk, not the host's temporary directory, which
        // is a tmpfs on many hosts: /var/tmp, else where this test's program
        // was built.
        let built = std::env::current_exe()
            .ok()
            .and_then(|exe| exe.parent().map(Path::to_path_buf));
        let on_the_disk = [Some(PathBuf::from("/var/tmp")), built]
            .into_iter()
            .flatten()
            .filter(|at| {
                nix::sys::statfs::statfs(at)
                    .is_ok_and(|found| found.filesystem_type() != nix::sys::statfs::TMPFS_MAGIC)
            })
            .find_map(|at| tempfile::tempdir_in(at).ok());
        let place = memory.path().join("run");
        std::fs::create_dir(&place).unwrap();
        std::fs::write(place.join("kept"), b"kept").unwrap();
        let device = std::fs::metadata(memory.path()).unwrap().dev();
        let below = File::open(&place).unwrap();
        assert_eq!(
            copy_into(&below, &File::open(&place).unwrap(), device),
            None,
            "the place it copies from, a tmpfs"
        );
        assert_eq!(std::fs::read(place.join("kept")).unwrap(), b"kept");
        let Some(on_the_disk) = on_the_disk else {
            // Said as ./check counts a test its host cannot run whole: to the
            // parent, which says it on standard error, and in the file
            // VIRTAX_CHECK_SKIPPED names.
            let line = "LACKING disks::memory::inside_a_copy_goes_into_a_tmpfs_of_its_own_alone: the case of a place apart that is no tmpfs, for neither /var/tmp nor the test's own directory is on a disk here\n";
            drop(std::io::Write::write_all(
                &mut std::io::stdout(),
                line.as_bytes(),
            ));
            if let Some(file) = std::env::var_os("VIRTAX_CHECK_SKIPPED")
                && let Ok(mut file) = std::fs::OpenOptions::new().append(true).open(file)
            {
                drop(std::io::Write::write_all(&mut file, line.as_bytes()));
            }
            return;
        };
        assert_eq!(
            copy_into(&below, &File::open(on_the_disk.path()).unwrap(), device),
            None,
            "a place apart that is no tmpfs"
        );
        assert!(!on_the_disk.path().join("kept").exists());
    }
}
