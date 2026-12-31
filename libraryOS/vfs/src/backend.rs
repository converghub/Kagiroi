//! The operations a backend implements. Every name is one component relative
//! to a directory node; every time is supplied by the caller.
use crate::{
    caps::BackendInfo,
    error::{Error, Result},
    name::{Match, Name},
    node::{
        AttributeChange, Attributes, Create, DirEntry, LinkKind, NodeId, PageGrant, Replace,
        Security, Stream, Timestamp,
    },
};
use alloc::vec::Vec;

pub trait Backend {
    fn info(&self) -> BackendInfo;
    fn root(&self) -> NodeId;

    fn lookup(&mut self, directory: NodeId, name: Name<'_>, how: Match) -> Result<NodeId>;
    /// The directory that holds `directory`; the root is its own parent.
    fn parent(&mut self, directory: NodeId) -> Result<NodeId>;
    fn attributes(&mut self, node: NodeId) -> Result<Attributes>;
    fn set_attributes(
        &mut self,
        node: NodeId,
        change: &AttributeChange,
        now: Timestamp,
    ) -> Result<()>;

    fn create(
        &mut self,
        directory: NodeId,
        name: Name<'_>,
        what: Create<'_>,
        security: &Security,
        now: Timestamp,
    ) -> Result<NodeId>;
    /// A further name for an existing node that is not a directory.
    fn link(
        &mut self,
        node: NodeId,
        directory: NodeId,
        name: Name<'_>,
        now: Timestamp,
    ) -> Result<()>;
    /// Removes one name. A directory must be empty. A node that is still
    /// retained keeps its contents until it is released.
    fn remove(&mut self, directory: NodeId, name: Name<'_>, now: Timestamp) -> Result<()>;
    fn rename(
        &mut self,
        from: (NodeId, Name<'_>),
        to: (NodeId, Name<'_>),
        how: Replace,
        now: Timestamp,
    ) -> Result<()>;
    /// Every entry of the directory, in the backend's order. The caller keeps
    /// its own position; a directory may change between two calls.
    fn read_directory(
        &mut self,
        directory: NodeId,
        entry: &mut dyn FnMut(DirEntry<'_>) -> Result<()>,
    ) -> Result<()>;
    fn link_target(&mut self, node: NodeId, target: &mut Vec<u8>) -> Result<LinkKind>;

    /// Bytes read; fewer than requested only at the end of the stream.
    fn read(
        &mut self,
        node: NodeId,
        stream: Stream<'_>,
        offset: u64,
        output: &mut [u8],
    ) -> Result<usize>;
    /// The logical byte position of data or a hole on a regular file.
    /// None means no requested extent exists at or after this offset.
    /// NotSupported leaves the caller's existing coarse seek behavior intact.
    fn seek_file_extent(
        &mut self,
        _node: NodeId,
        _offset: u64,
        _want_data: bool,
    ) -> Result<Option<u64>> {
        Err(Error::NotSupported)
    }

    /// All of `data` is stored or nothing changes.
    fn write(
        &mut self,
        node: NodeId,
        stream: Stream<'_>,
        offset: u64,
        data: &[u8],
        now: Timestamp,
    ) -> Result<()>;
    fn resize(
        &mut self,
        node: NodeId,
        stream: Stream<'_>,
        length: u64,
        now: Timestamp,
    ) -> Result<()>;

    /// Everything accepted so far is as durable as the backend declares.
    fn sync(&mut self) -> Result<()>;

    /// Do one bounded portion of any preparation needed for a read-only
    /// open. A false result means there is more work and no description
    /// was acquired. Each caller must still resolve the name and check its
    /// rights on resumption, and call `retain` before exposing a handle.
    /// Backends may perform the whole check in `retain` as usual.
    fn prepare_retain(&mut self, _node: NodeId) -> Result<bool> {
        Ok(true)
    }

    /// An open description holds the node: its contents stay readable after
    /// its last name is removed, until the matching release.
    fn retain(&mut self, node: NodeId) -> Result<()>;
    fn release(&mut self, node: NodeId) -> Result<()>;

    /// Shares `pages` pages of a stream from page `first`, for backends that
    /// declare shared mapping. Each grant is delivered once, in order.
    fn map(
        &mut self,
        _node: NodeId,
        _stream: Stream<'_>,
        _first: u64,
        _pages: u32,
        _writable: bool,
        _grant: &mut dyn FnMut(PageGrant) -> Result<()>,
    ) -> Result<()> {
        Err(Error::NotSupported)
    }

    /// A nameless node holding the contents `node` has now, for backends that
    /// declare snapshots. It is retained once and never changes.
    fn snapshot(&mut self, _node: NodeId) -> Result<NodeId> {
        Err(Error::NotSupported)
    }

    /// A backend-defined request on a node, for backends that declare control.
    fn control(
        &mut self,
        _node: NodeId,
        _request: u32,
        _input: &[u8],
        _output: &mut Vec<u8>,
    ) -> Result<()> {
        Err(Error::NotSupported)
    }
}
