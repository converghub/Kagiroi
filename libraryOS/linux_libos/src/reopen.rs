//! A name request understood only by LinuxCompat and its libOS.
//! As with inotify, a leading slash distinguishes the operation from an
//! ordinary relative name. A held reference is local to its connection.
//! No component of the file's old path is looked up again.

use abi::compat_connection::{FILES_NAME_HEADER_BYTES_V1 as HEADER, FilesNameRequestV1};

pub const NAME: &[u8] = b"/proc/self/fd";

pub fn frame(reference: u64, flags: u32) -> [u8; HEADER + NAME.len()] {
    let head = FilesNameRequestV1 {
        operation: abi::linux_workspace::WorkspaceOperation::Open as u32,
        directory: reference,
        flags: flags | abi::proc_self::O_LARGEFILE,
        first_len: NAME.len() as u32,
        ..Default::default()
    };
    let mut out = [0; HEADER + NAME.len()];
    out[..HEADER].copy_from_slice(&head.to_bytes());
    out[HEADER..].copy_from_slice(NAME);
    out
}
