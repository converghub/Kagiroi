//! Immutable node descriptions keep their payload and cursor across
//! descriptor transfers and across changes to the original name.
use super::{
    boot_files::{FsNode, FsNodeData, FsNodeKind, FsNodes, directory_prefix},
    read_cursor::ReadCursor,
};
use crate::memory::{
    shared_mapping_owner::SharedMappingOwnerV1, shared_mapping_transaction,
    shared_object::SharedObject,
};
use crate::sync::Mutex;
use abi::errno::{EACCES, EINVAL, EISDIR, ENODEV, EOPNOTSUPP, ESRCH};
use abi::linux_memory::{FixedMapV1, MAP_FIXED_NOREPLACE, MAP_SHARED};
use alloc::{borrow::Cow, string::String, sync::Arc, vec::Vec};

#[derive(Clone, Debug)]
pub(crate) struct File {
    pub(crate) path: String,
    pub(crate) node: FsNode,
    pub(crate) position: Arc<ReadCursor>,
    /// A private label and payload supplied by the descriptor's creator.
    /// This description carries no authority over the boot name tree.
    pub(crate) content: bool,
}

impl File {
    pub(crate) fn new(path: String, node: FsNode, content: bool) -> Self {
        Self {
            path,
            node,
            position: Arc::new(ReadCursor::new()),
            content,
        }
    }

    pub(crate) fn read(
        &self,
        destination: u64,
        count: usize,
        offset: Option<usize>,
    ) -> Result<isize, isize> {
        if self.node.kind == FsNodeKind::Dir {
            return Err(-EISDIR);
        }
        let source = self.node.data.as_slice();
        self.position.transfer(destination, offset, |start| {
            let tail = source.get(start..).unwrap_or(&[]);
            let n = tail.len().min(count).min(64 * 1024);
            Ok((Cow::Borrowed(&tail[..n]), start + n))
        })
    }
}

static MMAP_FILE_LAZY_OUTPUT: crate::log::diagnostic_budget::SerialOutputBudget =
    crate::log::diagnostic_budget::SerialOutputBudget::new();

/// Lend an immutable extent under its original mode. Only archive-backed
/// descriptions have this authority. Other bytes go through the libOS.
pub(crate) fn map_boot_file<F: Clone + Send + 'static>(
    pid: u32,
    file: &File,
    map: FixedMapV1,
    fd: i32,
    offset: usize,
    needs_shared: bool,
    maps: &Arc<Mutex<Vec<SharedMappingOwnerV1<SharedObject<F>>>>>,
) -> Result<u64, isize> {
    if needs_shared {
        if map.flags & !MAP_FIXED_NOREPLACE != MAP_SHARED {
            return Err(-EOPNOTSUPP);
        }
        let origin =
            crate::proc::execution_address_identity::proc_execution_address_identity_for_pid(pid)
                .ok_or(-ESRCH)?;
        let FsNodeData::InitramfsRange { bytes, .. } = file.node.data else {
            return Err(-EACCES);
        };
        return crate::memory::proc_mem::map_shared_read_only_file(
            origin,
            map.addr,
            map.len as usize,
            map.prot,
            bytes,
            offset,
            map.no_replace,
        )
        .map_err(|errno| -errno);
    }
    let FsNodeData::InitramfsRange { bytes, .. } = file.node.data else {
        return Err(-ENODEV);
    };
    let (address, valid_len) =
        shared_mapping_transaction::map_private_file(pid, map, bytes, offset, maps)?;
    if MMAP_FILE_LAZY_OUTPUT.admit() {
        let _ = core::fmt::Write::write_fmt(
            &mut crate::arch::aarch64::UartWriter,
            format_args!(
                "[LINUX][MMAP_FILE_LAZY] pid={} fd={} path={} off=0x{:x} len=0x{:x} valid=0x{:x} prot=0x{:x} flags=0x{:x} addr=0x{:x} sampled=1\n",
                pid,
                fd,
                file.path.as_str(),
                offset,
                map.len,
                valid_len,
                map.prot,
                map.flags,
                address,
            ),
        );
    }
    Ok(address)
}

pub(crate) type Entries = Arc<[(String, FsNodeKind)]>;

#[derive(Clone, Debug)]
pub(crate) struct Directory {
    pub(crate) file: File,
    entries: Entries,
}

impl Directory {
    pub(crate) fn new(file: File, entries: Entries) -> Self {
        Self { file, entries }
    }

    /// The name and recorded node must still name the same archive
    /// directory, including all retained ancestors of that directory.
    pub(crate) fn archive_snapshot(
        nodes: &FsNodes,
        path: &str,
        node: &FsNode,
    ) -> Result<Entries, isize> {
        if !nodes.retains_archive_node(path, node) {
            return Err(-EACCES);
        }
        let prefix = directory_prefix(path);
        Ok(Self::snapshot(nodes, path, |name| {
            nodes
                .get(&alloc::format!("{prefix}{name}"))
                .is_some_and(|entry| matches!(entry.data, FsNodeData::InitramfsRange { .. }))
        }))
    }

    pub(crate) fn snapshot(nodes: &FsNodes, path: &str, include: impl Fn(&str) -> bool) -> Entries {
        nodes
            .directory_entries(path)
            .into_iter()
            .filter(|(name, _)| matches!(*name, "." | "..") || include(name))
            .map(|(name, kind)| (String::from(name), kind))
            .collect::<Vec<_>>()
            .into()
    }

    /// Export only names and kinds held at open. No lock spans either copy.
    /// The two snapshots of the file position bind the reply to the same
    /// position even when the description is shared across processes.
    pub(crate) fn list(
        &self,
        identity: u64,
        destination: u64,
        capacity: u64,
        scratch: u64,
        progress: u64,
    ) -> Result<isize, isize> {
        use crate::memory::io_copy;
        use abi::proc_self as wire;
        const NR: usize = abi::syscall::SYS_EXO_PROC_SELF_V1;
        const HEADER: usize = wire::DIRECTORY_HEADER_V1;
        let mut batch = Vec::new();
        batch
            .try_reserve_exact(wire::DIRECTORY_BYTES_V1)
            .map_err(|_| -abi::errno::ENOMEM)?;
        if progress == 0 {
            let start = self.file.position.get();
            if start >= self.entries.len() {
                return Ok(0);
            }
            batch.extend_from_slice(&identity.to_le_bytes());
            batch.extend_from_slice(&(start as u64).to_le_bytes());
            for (name, kind) in &self.entries[start..] {
                let room = wire::DIRECTORY_BYTES_V1 - batch.len();
                if name.len() + 3 > room {
                    break;
                }
                batch.extend_from_slice(&(name.len() as u16).to_le_bytes());
                batch.push(match kind {
                    FsNodeKind::File => wire::ENTRY_FILE_V1,
                    FsNodeKind::Dir => wire::ENTRY_DIRECTORY_V1,
                    FsNodeKind::Symlink => wire::ENTRY_LINK_V1,
                });
                batch.extend_from_slice(name.as_bytes());
            }
            if batch.len() == HEADER {
                return Err(-EINVAL);
            }
            io_copy::write_current(NR, scratch, &batch)?;
            return Ok(batch.len() as isize);
        }
        let (entries, bytes) = wire::directory_progress_v1(progress, capacity).ok_or(-EINVAL)?;
        batch.resize(HEADER + bytes, 0);
        io_copy::read_current(NR, scratch, &mut batch)?;
        if batch[..8] != identity.to_le_bytes() {
            return Err(-abi::errno::EAGAIN);
        }
        let expected = u64::from_le_bytes(batch[8..HEADER].try_into().unwrap()) as usize;
        let next = expected
            .checked_add(entries)
            .filter(|end| *end <= self.entries.len())
            .ok_or(-EINVAL)?;
        self.file.position.transfer(destination, None, |start| {
            if start != expected {
                return Err(-abi::errno::EAGAIN);
            }
            Ok((Cow::Borrowed(&batch[HEADER..]), next))
        })
    }
}
