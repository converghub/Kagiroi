//! The secret under which the programs that may open a FIFO, or bind or
//! connect a socket's name, meet in the Kernel's table of names
//! (`abi::channel::KEY_SECRET_BYTES_V1`).
//!
//! That table compares keys and asks nobody's leave, so a node's number,
//! which `stat` shows, must not be a key. The secret is a digest of the node
//! with random bytes only this server has: it is the same for everyone who
//! asks and through a rename, another node's is another one (numbers are
//! never given twice), and it takes no memory for each node.
use abi::channel::KEY_SECRET_BYTES_V1 as BYTES;
use abi::linux_workspace::WorkspaceIdentity;
use alloc::vec::Vec;
use sha2::{Digest, Sha256};

const KEY_BYTES: usize = abi::syscall::RANDOM_BYTES_MAX_V1;

/// This server's random bytes, from the first name that needed them on.
static KEY: spin::Mutex<Option<[u8; KEY_BYTES]>> = spin::Mutex::new(None);

fn random() -> Option<[u8; KEY_BYTES]> {
    #[cfg_attr(not(target_os = "none"), allow(unused_mut))]
    let mut key = [7; KEY_BYTES];
    #[cfg(target_os = "none")]
    // SAFETY: the Kernel writes at most `KEY_BYTES` bytes, into this array.
    let filled = unsafe {
        crate::arch::kagiroi_exo_syscall6(
            abi::syscall::SYS_EXO_RANDOM_BYTES_V1,
            key.as_mut_ptr() as usize,
            KEY_BYTES,
            0,
            0,
            0,
            0,
        )
    };
    #[cfg(not(target_os = "none"))]
    let filled = KEY_BYTES as isize;
    (filled == KEY_BYTES as isize).then_some(key)
}

/// The secret of node `number` of mount `mount` of `identity`, for a caller
/// the mount just let through. Without random bytes there is none: EIO.
pub(super) fn of(identity: WorkspaceIdentity, mount: u16, number: u64) -> Result<Vec<u8>, isize> {
    let key = {
        let mut kept = KEY.lock();
        if kept.is_none() {
            *kept = random();
        }
        kept.ok_or(-abi::errno::EIO)?
    };
    let digest = Sha256::new()
        .chain_update(key)
        .chain_update(identity.root_pid.to_le_bytes())
        .chain_update(identity.fs_namespace.to_le_bytes())
        .chain_update(identity.generation.to_le_bytes())
        .chain_update(mount.to_le_bytes())
        .chain_update(number.to_le_bytes())
        .finalize();
    Ok(digest[..BYTES].to_vec())
}
