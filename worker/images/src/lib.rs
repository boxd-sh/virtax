mod disk;
mod e2fsprogs;
mod go;

use std::collections::BTreeMap;
use std::fmt;
use std::fs::File;
use std::io;
use std::os::unix::fs::FileExt;

use serde::Deserialize;

pub use disk::{
    ClusterHooks, Granted, Made, MakeError, Making, NotGranted, Pools, PoolsError, Source, make,
    open_pools,
};
pub use e2fsprogs::{FinishError, Tool, finish};

/// Takes the bytes of a disk at the places they belong. A place never written
/// must read as zero.
pub trait Sink {
    fn write_at(&mut self, offset: u64, bytes: &[u8]) -> io::Result<()>;
}

impl Sink for File {
    fn write_at(&mut self, offset: u64, bytes: &[u8]) -> io::Result<()> {
        self.write_all_at(bytes, offset)
    }
}

impl<S: Sink + ?Sized> Sink for &mut S {
    fn write_at(&mut self, offset: u64, bytes: &[u8]) -> io::Result<()> {
        (**self).write_at(offset, bytes)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ImageName(String);

impl ImageName {
    pub fn new(name: impl Into<String>) -> Self {
        Self(name.into())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for ImageName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

#[derive(Clone, PartialEq, Eq)]
pub struct Credentials {
    pub username: String,
    pub password: String,
}

impl fmt::Debug for Credentials {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Credentials")
            .field("username", &self.username)
            .finish_non_exhaustive()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImageSays {
    pub image: ImageName,
    pub command: Vec<String>,
    pub args: Vec<String>,
    pub env: BTreeMap<String, String>,
    pub workdir: Option<String>,
    pub user: Option<String>,
}

#[derive(Deserialize)]
struct Said {
    command: Vec<String>,
    args: Vec<String>,
    env: BTreeMap<String, String>,
    workdir: String,
    user: String,
}

impl Said {
    fn of(self, image: ImageName) -> ImageSays {
        let given = |text: String| Some(text).filter(|text| !text.is_empty());
        ImageSays {
            image,
            command: self.command,
            args: self.args,
            env: self.env,
            workdir: given(self.workdir),
            user: given(self.user),
        }
    }
}

/// A file system as the writer leaves it: read-only, as large as its files and
/// without a journal, until [`finish`] makes it a machine's root.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Written {
    pub bytes: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Converted {
    pub file_system: Written,
    pub says: ImageSays,
}

#[derive(Debug, thiserror::Error)]
pub enum ImageError {
    #[error("no such image: {image}: {reason}")]
    NoSuchImage { image: ImageName, reason: String },
    #[error("the sink refused a write")]
    Sink(#[source] io::Error),
}

#[derive(Debug, thiserror::Error)]
pub enum UrlError {
    #[error("{url} could not be read: {reason}")]
    Unreadable { url: String, reason: String },
    #[error("the sink refused a write")]
    Sink(#[source] io::Error),
}

#[derive(Debug, thiserror::Error)]
pub enum EmptyError {
    #[error("the file system could not be written: {reason}")]
    Unwritten { reason: String },
    #[error("the sink refused a write")]
    Sink(#[source] io::Error),
}

/// Fetches the image for this host's architecture, without credentials unless
/// they are given, and writes its files into `sink` as one ext4 file system.
pub fn convert(
    image: &ImageName,
    credentials: Option<&Credentials>,
    sink: &mut dyn Sink,
) -> Result<Converted, ImageError> {
    let no_such = |reason: String| ImageError::NoSuchImage {
        image: image.clone(),
        reason,
    };
    match go::from_image(image.as_str(), credentials, sink) {
        go::Outcome::Done { bytes, text } => {
            let said: Said =
                serde_json::from_str(&text).map_err(|error| no_such(error.to_string()))?;
            Ok(Converted {
                file_system: Written { bytes },
                says: said.of(image.clone()),
            })
        }
        go::Outcome::Unusable(reason) => Err(no_such(reason)),
        go::Outcome::Refused(error) => Err(ImageError::Sink(error)),
    }
}

/// Writes an ext4 file system that holds nothing but lost+found.
pub fn empty(sink: &mut dyn Sink) -> Result<Written, EmptyError> {
    match go::empty(sink) {
        go::Outcome::Done { bytes, .. } => Ok(Written { bytes }),
        go::Outcome::Unusable(reason) => Err(EmptyError::Unwritten { reason }),
        go::Outcome::Refused(error) => Err(EmptyError::Sink(error)),
    }
}

/// Writes, byte for byte, what `url` serves with status 200, and returns how
/// many bytes there were.
pub fn from_url(url: &str, sink: &mut dyn Sink) -> Result<u64, UrlError> {
    match go::from_url(url, sink) {
        go::Outcome::Done { bytes, .. } => Ok(bytes),
        go::Outcome::Unusable(reason) => Err(UrlError::Unreadable {
            url: url.to_owned(),
            reason,
        }),
        go::Outcome::Refused(error) => Err(UrlError::Sink(error)),
    }
}

pub fn go_version() -> String {
    go::version()
}

#[cfg(test)]
mod tests;
