//! Failures in the vocabulary of the interface. Each personality maps them to
//! its own numbers (errno, NTSTATUS, ...); no backend returns those directly.

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Error {
    NotFound,
    Exists,
    NotDirectory,
    IsDirectory,
    NotEmpty,
    InvalidName,
    NameTooLong,
    InvalidArgument,
    ReadOnly,
    NoSpace,
    NotSupported,
    CrossMount,
    TooManyLinks,
    NoMemory,
    /// The device refused or lost an operation. The backend accepts no further
    /// change until it is mounted again.
    Io,
    /// Stored bytes do not form a state this backend ever committed.
    Corrupt,
}

pub type Result<T> = core::result::Result<T, Error>;
