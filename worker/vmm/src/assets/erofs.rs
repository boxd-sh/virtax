use std::collections::{BTreeMap, BTreeSet};
use std::ffi::{OsStr, OsString};
use std::fs::File;
use std::io::{self, Read};
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::os::unix::fs::FileExt;
use std::path::{Component, Path, PathBuf};

use super::tree::{Content, Meta, Node, Special};
use crate::proto::saved as plan;

pub const BLOCK: u64 = 4096;
pub const ALIGNMENT: u64 = 2 << 20;
const BLOCK_BITS: u8 = 12;
const SUPERBLOCK: u64 = 1024;
const MAGIC: u32 = 0xe0f5_e1e2;
const INODE: u64 = 64;
const SLOT: u64 = 32;
const DIRENT: usize = 12;
const NAME_MAX: usize = 255;
const META: u64 = 1;
const EXTENDED_FLAT_PLAIN: u16 = 1;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Room {
    pub inodes: u64,
    pub blocks: u64,
    pub directory_blocks: u64,
}

impl Default for Room {
    fn default() -> Self {
        Self {
            inodes: 4096,
            blocks: (64 << 20) / BLOCK,
            directory_blocks: 16,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FileType {
    Regular = 1,
    Directory = 2,
    Character = 3,
    Block = 4,
    Fifo = 5,
    Socket = 6,
    Symlink = 7,
}

#[derive(Debug, Clone)]
struct Directory {
    parent: usize,
    children: BTreeMap<OsString, usize>,
    start: u64,
    reserved: u64,
}

#[derive(Debug, Clone)]
enum Shape {
    Directory(Directory),
    Regular { start: u64, size: u64 },
    Symlink { start: u64, target: OsString },
    Special(Special, u64),
}

#[derive(Debug, Clone)]
struct Inode {
    meta: Meta,
    shape: Shape,
}

impl Inode {
    fn file_type(&self) -> FileType {
        match &self.shape {
            Shape::Directory(_) => FileType::Directory,
            Shape::Regular { .. } => FileType::Regular,
            Shape::Symlink { .. } => FileType::Symlink,
            Shape::Special(Special::Character, _) => FileType::Character,
            Shape::Special(Special::Block, _) => FileType::Block,
            Shape::Special(Special::Fifo, _) => FileType::Fifo,
            Shape::Special(Special::Socket, _) => FileType::Socket,
        }
    }

    fn mode(&self) -> u16 {
        let kind: u16 = match self.file_type() {
            FileType::Regular => 0o100000,
            FileType::Directory => 0o040000,
            FileType::Character => 0o020000,
            FileType::Block => 0o060000,
            FileType::Fifo => 0o010000,
            FileType::Socket => 0o140000,
            FileType::Symlink => 0o120000,
        };
        kind | (self.meta.permissions & 0o7777)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Addition {
    Regular {
        meta: Meta,
        contents: Vec<u8>,
    },
    Symlink {
        meta: Meta,
        target: OsString,
    },
    Directory {
        meta: Meta,
        children: BTreeMap<OsString, Addition>,
    },
}

impl Addition {
    pub fn meta(&self) -> Meta {
        match self {
            Self::Regular { meta, .. }
            | Self::Symlink { meta, .. }
            | Self::Directory { meta, .. } => *meta,
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum Unwritable {
    #[error("the name {0:?} is longer than 255 bytes or empty")]
    Name(OsString),
    #[error("the assets need more than 2^32 blocks")]
    TooLarge,
    #[error("{path} changed while it was written")]
    Changed { path: PathBuf },
    #[error("cannot read {path}")]
    Read {
        path: PathBuf,
        #[source]
        error: io::Error,
    },
    #[error("cannot write the image")]
    Write(#[source] io::Error),
}

#[derive(Debug, thiserror::Error)]
pub enum Refused {
    #[error("{0} is not a path inside the assets")]
    Path(PathBuf),
    #[error("{0} is in the way of a directory")]
    NotADirectory(PathBuf),
    #[error("{0} is already in the assets")]
    Exists(PathBuf),
    #[error("the assets have no room left for {0}")]
    Full(PathBuf),
    #[error(transparent)]
    Unwritable(#[from] Unwritable),
}

#[derive(Debug, Clone)]
pub struct Image {
    inodes: Vec<Inode>,
    inode_capacity: u64,
    next: u64,
    blocks: u64,
    room: Room,
    epoch: u64,
}

fn blocks_for(bytes: u64) -> u64 {
    bytes.div_ceil(BLOCK)
}

fn nid(index: usize) -> u64 {
    index as u64 * (INODE / SLOT)
}

fn checked_name(name: &OsStr) -> Result<&[u8], Unwritable> {
    let bytes = name.as_bytes();
    if bytes.is_empty() || bytes.len() > NAME_MAX {
        return Err(Unwritable::Name(name.to_os_string()));
    }
    Ok(bytes)
}

fn pack(entries: &[(&[u8], u64, FileType)]) -> Vec<Vec<u8>> {
    let mut blocks = Vec::new();
    let mut start = 0;
    let mut used = 0;
    for (index, (name, ..)) in entries.iter().enumerate() {
        let size = DIRENT + name.len();
        if index > start && used + size > BLOCK as usize {
            blocks.push(directory_block(&entries[start..index]));
            start = index;
            used = 0;
        }
        used += size;
    }
    if start < entries.len() {
        blocks.push(directory_block(&entries[start..]));
    }
    blocks
}

fn directory_block(entries: &[(&[u8], u64, FileType)]) -> Vec<u8> {
    let mut block = vec![0; BLOCK as usize];
    let mut name_at = entries.len() * DIRENT;
    for (index, (name, nid, kind)) in entries.iter().enumerate() {
        let at = index * DIRENT;
        block[at..at + 8].copy_from_slice(&nid.to_le_bytes());
        block[at + 8..at + 10].copy_from_slice(&(name_at as u16).to_le_bytes());
        block[at + 10] = *kind as u8;
        block[name_at..name_at + name.len()].copy_from_slice(name);
        name_at += name.len();
    }
    block
}

pub trait Store {
    fn write_at(&self, bytes: &[u8], at: u64) -> io::Result<()>;
}

impl Store for File {
    fn write_at(&self, bytes: &[u8], at: u64) -> io::Result<()> {
        self.write_all_at(bytes, at)
    }
}

fn write(image: &dyn Store, at: u64, bytes: &[u8]) -> Result<(), Unwritable> {
    image.write_at(bytes, at).map_err(Unwritable::Write)
}

impl Image {
    pub fn create(tree: &Node, room: Room, epoch: u64, out: &File) -> Result<Self, Unwritable> {
        let (image, sources) = Self::plan(tree, room, epoch)?;
        out.set_len(0).map_err(Unwritable::Write)?;
        out.set_len(image.blocks * BLOCK)
            .map_err(Unwritable::Write)?;
        for (index, source) in sources {
            let Shape::Regular { start, size } = image.inodes[index].shape else {
                continue;
            };
            copy(&source, size, out, start * BLOCK)?;
        }
        for index in 0..image.inodes.len() {
            image.write_contents(out, index)?;
            image.write_inode(out, index)?;
        }
        image.write_superblock(out)?;
        Ok(image)
    }

    pub fn planned(tree: &Node, room: Room, epoch: u64) -> Result<Self, Unwritable> {
        Ok(Self::plan(tree, room, epoch)?.0)
    }

    fn plan(
        tree: &Node,
        room: Room,
        epoch: u64,
    ) -> Result<(Self, Vec<(usize, PathBuf)>), Unwritable> {
        let mut inodes = Vec::new();
        let mut sources = Vec::new();
        let mut queue = std::collections::VecDeque::from([(tree, 0usize)]);
        while let Some((node, parent)) = queue.pop_front() {
            let index = inodes.len();
            let shape = match &node.content {
                Content::Directory(children) => {
                    let mut names = BTreeMap::new();
                    for (name, child) in children {
                        checked_name(name)?;
                        names.insert(name.clone(), index + queue.len() + 1);
                        queue.push_back((child, index));
                    }
                    Shape::Directory(Directory {
                        parent,
                        children: names,
                        start: 0,
                        reserved: 0,
                    })
                }
                Content::Regular { source, size } => {
                    sources.push((index, source.clone()));
                    Shape::Regular {
                        start: 0,
                        size: *size,
                    }
                }
                Content::Symlink(target) => Shape::Symlink {
                    start: 0,
                    target: target.clone(),
                },
                Content::Special(special, rdev) => Shape::Special(*special, *rdev),
            };
            inodes.push(Inode {
                meta: node.meta,
                shape,
            });
        }
        let inode_capacity = inodes.len() as u64 + room.inodes;
        let mut image = Self {
            next: META + blocks_for(inode_capacity * INODE),
            inode_capacity,
            inodes,
            blocks: 0,
            room,
            epoch,
        };
        for index in 0..image.inodes.len() {
            let blocks = match &image.inodes[index].shape {
                Shape::Directory(_) => {
                    image.directory_blocks(index).len() as u64 + room.directory_blocks
                }
                Shape::Regular { size, .. } => blocks_for(*size),
                Shape::Symlink { target, .. } => blocks_for(target.len() as u64),
                Shape::Special(..) => 0,
            };
            let start = if blocks == 0 { 0 } else { image.next };
            image.next += blocks;
            match &mut image.inodes[index].shape {
                Shape::Directory(directory) => {
                    directory.start = start;
                    directory.reserved = blocks;
                }
                Shape::Regular { start: at, .. } | Shape::Symlink { start: at, .. } => *at = start,
                Shape::Special(..) => {}
            }
        }
        image.blocks = ((image.next + room.blocks) * BLOCK).next_multiple_of(ALIGNMENT) / BLOCK;
        if image.blocks > u64::from(u32::MAX) {
            return Err(Unwritable::TooLarge);
        }
        Ok((image, sources))
    }

    pub fn bytes(&self) -> u64 {
        self.blocks * BLOCK
    }

    fn directory(&self, index: usize) -> Option<&Directory> {
        match &self.inodes.get(index)?.shape {
            Shape::Directory(directory) => Some(directory),
            _ => None,
        }
    }

    fn directory_blocks(&self, index: usize) -> Vec<Vec<u8>> {
        let Some(directory) = self.directory(index) else {
            return Vec::new();
        };
        let mut entries: Vec<(&[u8], u64, FileType)> = vec![
            (b".", nid(index), FileType::Directory),
            (b"..", nid(directory.parent), FileType::Directory),
        ];
        entries.extend(directory.children.iter().map(|(name, child)| {
            (
                name.as_bytes(),
                nid(*child),
                self.inodes[*child].file_type(),
            )
        }));
        entries.sort_by(|left, right| left.0.cmp(right.0));
        pack(&entries)
    }

    fn write_contents(&self, out: &dyn Store, index: usize) -> Result<(), Unwritable> {
        match &self.inodes[index].shape {
            Shape::Directory(directory) => {
                for (offset, block) in self.directory_blocks(index).iter().enumerate() {
                    write(out, (directory.start + offset as u64) * BLOCK, block)?;
                }
            }
            Shape::Symlink { start, target } => write(out, start * BLOCK, target.as_bytes())?,
            Shape::Regular { .. } | Shape::Special(..) => {}
        }
        Ok(())
    }

    fn write_inode(&self, out: &dyn Store, index: usize) -> Result<(), Unwritable> {
        let inode = &self.inodes[index];
        let (size, extent, nlink): (u64, u32, u32) = match &inode.shape {
            Shape::Directory(directory) => (
                self.directory_blocks(index).len() as u64 * BLOCK,
                directory.start as u32,
                2 + directory
                    .children
                    .values()
                    .filter(|child| self.directory(**child).is_some())
                    .count() as u32,
            ),
            Shape::Regular { start, size } => (*size, *start as u32, 1),
            Shape::Symlink { start, target } => (target.len() as u64, *start as u32, 1),
            Shape::Special(_, rdev) => (0, encode_device(*rdev), 1),
        };
        let mut bytes = [0u8; INODE as usize];
        bytes[0..2].copy_from_slice(&EXTENDED_FLAT_PLAIN.to_le_bytes());
        bytes[4..6].copy_from_slice(&inode.mode().to_le_bytes());
        bytes[8..16].copy_from_slice(&size.to_le_bytes());
        bytes[16..20].copy_from_slice(&extent.to_le_bytes());
        bytes[20..24].copy_from_slice(&(index as u32 + 1).to_le_bytes());
        bytes[24..28].copy_from_slice(&inode.meta.uid.to_le_bytes());
        bytes[28..32].copy_from_slice(&inode.meta.gid.to_le_bytes());
        bytes[32..40].copy_from_slice(&inode.meta.mtime.to_le_bytes());
        bytes[40..44].copy_from_slice(&inode.meta.nsec.to_le_bytes());
        bytes[44..48].copy_from_slice(&nlink.to_le_bytes());
        write(out, META * BLOCK + nid(index) * SLOT, &bytes)
    }

    fn write_superblock(&self, out: &dyn Store) -> Result<(), Unwritable> {
        let mut bytes = [0u8; 128];
        bytes[0..4].copy_from_slice(&MAGIC.to_le_bytes());
        bytes[12] = BLOCK_BITS;
        bytes[14..16].copy_from_slice(&(nid(0) as u16).to_le_bytes());
        bytes[16..24].copy_from_slice(&(self.inodes.len() as u64).to_le_bytes());
        bytes[24..32].copy_from_slice(&self.epoch.to_le_bytes());
        bytes[36..40].copy_from_slice(&(self.blocks as u32).to_le_bytes());
        bytes[40..44].copy_from_slice(&(META as u32).to_le_bytes());
        bytes[64..77].copy_from_slice(b"virtax-assets");
        write(out, SUPERBLOCK, &bytes)
    }

    pub fn left(&self) -> u64 {
        (self.blocks - self.next) * BLOCK
    }

    pub fn add(
        &mut self,
        out: &dyn Store,
        path: &Path,
        addition: &Addition,
    ) -> Result<(), Refused> {
        let mut names = Vec::new();
        for component in path.components() {
            match component {
                Component::Normal(name) => names.push(name),
                Component::CurDir => {}
                Component::RootDir | Component::ParentDir | Component::Prefix(_) => {
                    return Err(Refused::Path(path.to_path_buf()));
                }
            }
        }
        let Some((last, parents)) = names.split_last() else {
            return Err(Refused::Path(path.to_path_buf()));
        };
        for name in &names {
            checked_name(name)?;
        }
        let mut grown = self.clone();
        let made = grown.inodes.len();
        let mut touched = BTreeSet::new();
        let mut contents = Vec::new();
        let mut directory = 0;
        let mut place = PathBuf::new();
        for name in parents {
            place.push(name);
            directory = match grown.child(directory, name) {
                Some(child) if grown.directory(child).is_some() => child,
                Some(_) => return Err(Refused::NotADirectory(place)),
                None => {
                    touched.insert(directory);
                    let meta = Meta {
                        permissions: 0o755,
                        ..addition.meta()
                    };
                    let child = grown.open_directory(directory, name, meta, &place)?;
                    grown.reserve(child, &place)?;
                    child
                }
            };
        }
        place.push(last);
        grown.merge(
            directory,
            last,
            addition,
            &place,
            &mut touched,
            &mut contents,
        )?;
        for index in &touched {
            let Some(directory) = grown.directory(*index) else {
                continue;
            };
            if grown.directory_blocks(*index).len() as u64 > directory.reserved {
                return Err(Refused::Full(path.to_path_buf()));
            }
        }
        for (start, bytes) in contents {
            write(out, start * BLOCK, bytes)?;
        }
        for index in made..grown.inodes.len() {
            grown.write_contents(out, index)?;
            grown.write_inode(out, index)?;
        }
        for index in touched.iter().rev().filter(|index| **index < made) {
            grown.write_contents(out, *index)?;
            grown.write_inode(out, *index)?;
        }
        grown.write_superblock(out)?;
        *self = grown;
        Ok(())
    }

    fn child(&self, directory: usize, name: &OsStr) -> Option<usize> {
        self.directory(directory)?.children.get(name).copied()
    }

    fn merge<'a>(
        &mut self,
        directory: usize,
        name: &OsStr,
        addition: &'a Addition,
        place: &Path,
        touched: &mut BTreeSet<usize>,
        contents: &mut Vec<(u64, &'a [u8])>,
    ) -> Result<(), Refused> {
        match (self.child(directory, name), addition) {
            (None, _) => {
                touched.insert(directory);
                self.grow(directory, name, addition, place, contents)?;
            }
            (Some(child), Addition::Directory { children, .. })
                if self.directory(child).is_some() =>
            {
                for (name, addition) in children {
                    checked_name(name)?;
                    self.merge(child, name, addition, &place.join(name), touched, contents)?;
                }
            }
            (Some(_), _) => return Err(Refused::Exists(place.to_path_buf())),
        }
        Ok(())
    }

    fn grow<'a>(
        &mut self,
        parent: usize,
        name: &OsStr,
        addition: &'a Addition,
        place: &Path,
        contents: &mut Vec<(u64, &'a [u8])>,
    ) -> Result<usize, Refused> {
        match addition {
            Addition::Regular {
                meta,
                contents: bytes,
            } => {
                let size = bytes.len() as u64;
                let start = self.allocate(blocks_for(size), place)?;
                contents.push((start, bytes));
                self.place(
                    parent,
                    name,
                    Inode {
                        meta: *meta,
                        shape: Shape::Regular { start, size },
                    },
                    place,
                )
            }
            Addition::Symlink { meta, target } => {
                let start = self.allocate(blocks_for(target.len() as u64), place)?;
                self.place(
                    parent,
                    name,
                    Inode {
                        meta: *meta,
                        shape: Shape::Symlink {
                            start,
                            target: target.clone(),
                        },
                    },
                    place,
                )
            }
            Addition::Directory { meta, children } => {
                let index = self.open_directory(parent, name, *meta, place)?;
                for (name, child) in children {
                    checked_name(name)?;
                    self.grow(index, name, child, &place.join(name), contents)?;
                }
                self.reserve(index, place)?;
                Ok(index)
            }
        }
    }

    fn open_directory(
        &mut self,
        parent: usize,
        name: &OsStr,
        meta: Meta,
        place: &Path,
    ) -> Result<usize, Refused> {
        self.place(
            parent,
            name,
            Inode {
                meta,
                shape: Shape::Directory(Directory {
                    parent,
                    children: BTreeMap::new(),
                    start: 0,
                    reserved: 0,
                }),
            },
            place,
        )
    }

    fn reserve(&mut self, index: usize, place: &Path) -> Result<(), Refused> {
        let blocks = self.directory_blocks(index).len() as u64 + self.room.directory_blocks;
        let start = self.allocate(blocks, place)?;
        if let Shape::Directory(made) = &mut self.inodes[index].shape {
            made.start = start;
            made.reserved = blocks;
        }
        Ok(())
    }

    fn place(
        &mut self,
        directory: usize,
        name: &OsStr,
        inode: Inode,
        path: &Path,
    ) -> Result<usize, Refused> {
        let index = self.inodes.len();
        if index as u64 >= self.inode_capacity {
            return Err(Refused::Full(path.to_path_buf()));
        }
        self.inodes.push(inode);
        if let Shape::Directory(parent) = &mut self.inodes[directory].shape {
            parent.children.insert(name.to_os_string(), index);
        }
        Ok(index)
    }

    fn allocate(&mut self, blocks: u64, path: &Path) -> Result<u64, Refused> {
        if blocks == 0 {
            return Ok(0);
        }
        let start = self.next;
        if start + blocks > self.blocks {
            return Err(Refused::Full(path.to_path_buf()));
        }
        self.next += blocks;
        Ok(start)
    }
}

fn encode_device(rdev: u64) -> u32 {
    let major = ((rdev >> 8) & 0xfff) as u32 | ((rdev >> 32) & !0xfff) as u32;
    let minor = (rdev & 0xff) as u32 | ((rdev >> 12) & !0xff) as u32;
    (minor & 0xff) | (major << 8) | ((minor & !0xff) << 12)
}

fn copy(source: &Path, size: u64, out: &File, at: u64) -> Result<(), Unwritable> {
    let read = |error| Unwritable::Read {
        path: source.to_path_buf(),
        error,
    };
    let mut file = File::open(source).map_err(read)?;
    let mut buffer = vec![0; 1 << 20];
    let mut done = 0;
    loop {
        let count = file.read(&mut buffer).map_err(read)?;
        if count == 0 {
            break;
        }
        if done + count as u64 > size {
            return Err(Unwritable::Changed {
                path: source.to_path_buf(),
            });
        }
        write(out, at + done, &buffer[..count])?;
        done += count as u64;
    }
    if done != size {
        return Err(Unwritable::Changed {
            path: source.to_path_buf(),
        });
    }
    Ok(())
}

#[derive(Debug, thiserror::Error)]
#[error("the assets' plan is damaged: {0}")]
pub struct BadPlan(pub &'static str);

impl Image {
    pub fn planned_as(&self) -> plan::Plan {
        plan::Plan {
            inode_capacity: self.inode_capacity,
            next: self.next,
            blocks: self.blocks,
            room: Some(plan::PlanRoom {
                inodes: self.room.inodes,
                blocks: self.room.blocks,
                directory_blocks: self.room.directory_blocks,
            }),
            epoch: self.epoch,
            inodes: self.inodes.iter().map(Inode::plan).collect(),
        }
    }

    pub fn from_plan(plan: plan::Plan) -> Result<Self, BadPlan> {
        let room = plan.room.ok_or(BadPlan("it has no room"))?;
        let count = plan.inodes.len();
        let inodes = plan
            .inodes
            .into_iter()
            .map(|inode| Inode::from_plan(inode, count))
            .collect::<Result<Vec<_>, _>>()?;
        if inodes.is_empty() || plan.next > plan.blocks || (count as u64) > plan.inode_capacity {
            return Err(BadPlan("its sizes do not fit"));
        }
        Ok(Self {
            inodes,
            inode_capacity: plan.inode_capacity,
            next: plan.next,
            blocks: plan.blocks,
            room: Room {
                inodes: room.inodes,
                blocks: room.blocks,
                directory_blocks: room.directory_blocks,
            },
            epoch: plan.epoch,
        })
    }
}

impl Inode {
    fn plan(&self) -> plan::PlanInode {
        use plan::plan_inode::Shape as Planned;
        let shape = match &self.shape {
            Shape::Directory(directory) => Planned::Directory(plan::PlanDirectory {
                parent: directory.parent as u64,
                children: directory
                    .children
                    .iter()
                    .map(|(name, index)| plan::PlanChild {
                        name: name.as_bytes().to_vec(),
                        index: *index as u64,
                    })
                    .collect(),
                start: directory.start,
                reserved: directory.reserved,
            }),
            Shape::Regular { start, size } => Planned::Regular(plan::PlanRegular {
                start: *start,
                size: *size,
            }),
            Shape::Symlink { start, target } => Planned::Symlink(plan::PlanSymlink {
                start: *start,
                target: target.as_bytes().to_vec(),
            }),
            Shape::Special(special, rdev) => Planned::Special(plan::PlanSpecial {
                kind: match special {
                    Special::Character => 0,
                    Special::Block => 1,
                    Special::Fifo => 2,
                    Special::Socket => 3,
                },
                rdev: *rdev,
            }),
        };
        plan::PlanInode {
            permissions: u32::from(self.meta.permissions),
            uid: self.meta.uid,
            gid: self.meta.gid,
            mtime: self.meta.mtime,
            nsec: self.meta.nsec,
            shape: Some(shape),
        }
    }

    fn from_plan(inode: plan::PlanInode, count: usize) -> Result<Self, BadPlan> {
        use plan::plan_inode::Shape as Planned;
        let index = |value: u64| {
            usize::try_from(value)
                .ok()
                .filter(|index| *index < count)
                .ok_or(BadPlan("an inode names one that is not there"))
        };
        let shape = match inode.shape.ok_or(BadPlan("an inode has no shape"))? {
            Planned::Directory(directory) => Shape::Directory(Directory {
                parent: index(directory.parent)?,
                children: directory
                    .children
                    .into_iter()
                    .map(|child| Ok((OsString::from_vec(child.name), index(child.index)?)))
                    .collect::<Result<_, BadPlan>>()?,
                start: directory.start,
                reserved: directory.reserved,
            }),
            Planned::Regular(regular) => Shape::Regular {
                start: regular.start,
                size: regular.size,
            },
            Planned::Symlink(symlink) => Shape::Symlink {
                start: symlink.start,
                target: OsString::from_vec(symlink.target),
            },
            Planned::Special(special) => Shape::Special(
                match special.kind {
                    0 => Special::Character,
                    1 => Special::Block,
                    2 => Special::Fifo,
                    3 => Special::Socket,
                    _ => return Err(BadPlan("an inode is of no kind known")),
                },
                special.rdev,
            ),
        };
        Ok(Self {
            meta: Meta {
                permissions: u16::try_from(inode.permissions)
                    .map_err(|_| BadPlan("an inode's permissions are out of range"))?,
                uid: inode.uid,
                gid: inode.gid,
                mtime: inode.mtime,
                nsec: inode.nsec,
            },
            shape,
        })
    }
}
