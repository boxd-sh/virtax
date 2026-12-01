use nix::errno::Errno;
use tonic::{Code, Status};
use virtax_init_proto::files as proto;
use virtax_program::failure;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Kind {
    NotFound,
    Denied,
    Exists,
    IsDirectory,
    NotDirectory,
    NotEmpty,
    NotRegular,
    Busy,
    CrossDevice,
    ReadOnly,
    Loop,
    TooLong,
    NoSpace,
    IoError,
}

impl Kind {
    pub(crate) fn of(errno: Errno) -> Self {
        match errno {
            Errno::ENOENT => Self::NotFound,
            Errno::EACCES | Errno::EPERM => Self::Denied,
            Errno::EEXIST => Self::Exists,
            Errno::EISDIR => Self::IsDirectory,
            Errno::ENOTDIR => Self::NotDirectory,
            Errno::ENOTEMPTY => Self::NotEmpty,
            Errno::EBUSY | Errno::ETXTBSY => Self::Busy,
            Errno::EXDEV => Self::CrossDevice,
            Errno::EROFS => Self::ReadOnly,
            Errno::ELOOP => Self::Loop,
            Errno::ENAMETOOLONG => Self::TooLong,
            Errno::ENOSPC | Errno::EDQUOT => Self::NoSpace,
            _ => Self::IoError,
        }
    }
}

#[derive(Debug)]
pub(crate) enum Failure {
    At(Kind, Vec<u8>),
    BadPath,
    SizeMismatch { said: u64, arrived: u64 },
}

impl From<Failure> for Status {
    fn from(refused: Failure) -> Self {
        let (kind, path) = match refused {
            Failure::BadPath => {
                return failure(
                    Code::InvalidArgument,
                    "this is not a path: it is empty or has a zero byte in it",
                    "virtax.files.BadPath",
                    &proto::BadPath {},
                );
            }
            Failure::SizeMismatch { said, arrived } => {
                return failure(
                    Code::InvalidArgument,
                    "fewer or more bytes arrived than the write said it would send",
                    "virtax.files.SizeMismatch",
                    &proto::SizeMismatch { said, arrived },
                );
            }
            Failure::At(kind, path) => (kind, path),
        };
        match kind {
            Kind::NotFound => failure(
                Code::NotFound,
                "nothing is at this path",
                "virtax.files.NotFound",
                &proto::NotFound { path },
            ),
            Kind::Denied => failure(
                Code::PermissionDenied,
                "the machine's user may not do this here",
                "virtax.files.Denied",
                &proto::Denied { path },
            ),
            Kind::Exists => failure(
                Code::FailedPrecondition,
                "something is at this path already",
                "virtax.files.Exists",
                &proto::Exists { path },
            ),
            Kind::IsDirectory => failure(
                Code::FailedPrecondition,
                "this is a directory",
                "virtax.files.IsDirectory",
                &proto::IsDirectory { path },
            ),
            Kind::NotDirectory => failure(
                Code::FailedPrecondition,
                "a part of the path is not a directory",
                "virtax.files.NotDirectory",
                &proto::NotDirectory { path },
            ),
            Kind::NotEmpty => failure(
                Code::FailedPrecondition,
                "the directory is not empty",
                "virtax.files.NotEmpty",
                &proto::NotEmpty { path },
            ),
            Kind::NotRegular => failure(
                Code::FailedPrecondition,
                "only a regular file can be read or written this way",
                "virtax.files.NotRegular",
                &proto::NotRegular { path },
            ),
            Kind::Busy => failure(
                Code::FailedPrecondition,
                "the path is in use, as a mount point is",
                "virtax.files.Busy",
                &proto::Busy { path },
            ),
            Kind::CrossDevice => failure(
                Code::FailedPrecondition,
                "the two paths are on different file systems",
                "virtax.files.CrossDevice",
                &proto::CrossDevice { path },
            ),
            Kind::ReadOnly => failure(
                Code::FailedPrecondition,
                "the file system cannot be written",
                "virtax.files.ReadOnly",
                &proto::ReadOnly { path },
            ),
            Kind::Loop => failure(
                Code::InvalidArgument,
                "symlinks on the path lead in a circle",
                "virtax.files.Loop",
                &proto::Loop { path },
            ),
            Kind::TooLong => failure(
                Code::InvalidArgument,
                "a name on the path is too long",
                "virtax.files.TooLong",
                &proto::TooLong { path },
            ),
            Kind::NoSpace => failure(
                Code::ResourceExhausted,
                "the file system is full",
                "virtax.files.NoSpace",
                &proto::NoSpace { path },
            ),
            Kind::IoError => failure(
                Code::Unavailable,
                "the disk under the file system failed",
                "virtax.files.IoError",
                &proto::IoError { path },
            ),
        }
    }
}

pub(crate) trait At<T> {
    fn at(self, path: &[u8]) -> Result<T, Failure>;
}

impl<T> At<T> for Result<T, Errno> {
    fn at(self, path: &[u8]) -> Result<T, Failure> {
        self.map_err(|errno| Failure::At(Kind::of(errno), path.to_vec()))
    }
}

impl<T> At<T> for Result<T, std::io::Error> {
    fn at(self, path: &[u8]) -> Result<T, Failure> {
        self.map_err(|error| error.raw_os_error().map_or(Errno::EIO, Errno::from_raw))
            .at(path)
    }
}
