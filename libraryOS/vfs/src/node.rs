//! Nodes and their attributes, in a form that can carry POSIX, Windows and
//! macOS metadata side by side. A backend stores what it declared it can store.
use alloc::vec::Vec;

/// Unique within one backend. Never zero.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub struct NodeId(pub u64);

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum NodeKind {
    File,
    Directory,
    Link,
    Fifo,
    Socket,
    /// A character or block device; its numbers are in the attributes.
    Device,
}

/// Major and minor numbers of a device node.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct DeviceNumber {
    pub block: bool,
    pub major: u32,
    pub minor: u32,
}

/// Nanoseconds since 1970-01-01T00:00:00Z.
#[derive(Clone, Copy, Debug, Default, Eq, Ord, PartialEq, PartialOrd)]
pub struct Timestamp(pub i64);

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Times {
    pub accessed: Timestamp,
    pub modified: Timestamp,
    /// Last change of attributes or links.
    pub changed: Timestamp,
    pub created: Timestamp,
}

/// Owner, group and the twelve permission bits. Deciding access from them is
/// the personality's work; the backend only stores them.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Posix {
    pub uid: u32,
    pub gid: u32,
    pub mode: u16,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum AclKind {
    Nfs4,
    WindowsDescriptor,
    Other(u32),
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Acl {
    pub kind: AclKind,
    pub bytes: Vec<u8>,
}

/// Either description may be absent. When both are present the personality
/// that changed one decides how the other follows.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Security {
    pub posix: Option<Posix>,
    pub acl: Option<Acl>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Attributes {
    pub kind: NodeKind,
    /// Length of the data stream; of the stored target for a link.
    pub size: u64,
    pub links: u32,
    pub times: Times,
    pub security: Security,
    /// Present exactly for a device node.
    pub device: Option<DeviceNumber>,
}

/// Fields left `None` keep their value.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct AttributeChange {
    pub posix: Option<Posix>,
    /// `Some(None)` removes the stored list.
    pub acl: Option<Option<Acl>>,
    pub accessed: Option<Timestamp>,
    pub modified: Option<Timestamp>,
    pub created: Option<Timestamp>,
}

/// What a link node means. Following it is the personality's work.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum LinkKind {
    /// A POSIX symbolic link: the bytes are a path in that personality.
    Symbolic,
    /// A Windows reparse point with its tag.
    Reparse(u32),
    Other(u32),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Create<'a> {
    File,
    Directory,
    Fifo,
    Socket,
    Link(LinkKind, &'a [u8]),
    Device(DeviceNumber),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Replace {
    /// Fail if the destination name exists.
    Never,
    /// Replace an existing file, link or empty directory of a matching kind.
    Allowed,
}

/// Which byte stream of a node. Every node kind that holds bytes has `Data`.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Stream<'a> {
    Data,
    /// An alternate data stream or resource fork, by name.
    Named(&'a [u8]),
}

/// One page of a file as the backend shares it. The two words are a
/// capability the personality hands to the Kernel; this crate never reads them.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct PageGrant {
    /// Index of the page within the stream.
    pub page: u64,
    pub capability: [u64; 2],
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct DirEntry<'a> {
    pub name: &'a [u8],
    pub node: NodeId,
    pub kind: NodeKind,
}
