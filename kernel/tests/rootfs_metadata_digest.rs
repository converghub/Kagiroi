// Exercise the kernel's file representations against a fixed archive.
#![allow(dead_code)]
extern crate alloc;

#[path = "../src/storage/boot_files.rs"]
mod boot_files;
#[path = "../src/storage/boot_namespace.rs"]
mod boot_namespace;
#[path = "../src/storage/path_reservations.rs"]
mod path_reservations;

#[path = "../src/cap"]
mod cap {
    pub(crate) mod sha256_accel;
}

use boot_files::{FsNode, FsNodeData, FsNodeKind};
use boot_namespace::BootNamespace;
#[path = "../src/storage/rootfs_metadata_digest.rs"]
mod rootfs_metadata_digest;

fn sealed(bytes: &[u8]) -> &'static [u8; 32] {
    use sha2::{Digest, Sha256};
    Box::leak(Box::new(Sha256::digest(bytes).into()))
}

#[test]
fn one_path_can_change_its_archive_extent_or_become_inline() {
    use rootfs_metadata_digest::metadata_bytes;
    use sha2::{Digest, Sha256};
    let mut fs = BootNamespace::new(|_| {});
    fs.nodes.insert(
        "/program".to_string(),
        FsNode {
            kind: FsNodeKind::File,
            mode: 0o755,
            data: FsNodeData::InitramfsRange {
                slot: 0,
                readonly_export: false,
                bytes: b"\x7fELF",
                content_digest: sealed(b"\x7fELF"),
                uid: 0,
                gid: 0,
            },
        },
    );
    let mut node = fs.nodes.get("/program").unwrap().into_owned();
    assert_eq!(
        metadata_bytes(&node.data),
        (4, Sha256::digest(b"\x7fELF").into())
    );
    node.data = FsNodeData::InitramfsRange {
        slot: 0,
        readonly_export: false,
        bytes: b"payload",
        content_digest: sealed(b"payload"),
        uid: 0,
        gid: 0,
    };
    assert_eq!(
        metadata_bytes(&node.data),
        (7, Sha256::digest(b"payload").into())
    );
    // A node the Kernel made in memory (stage 5c: no Linux call changes
    // a boot file's bytes) is digested from its own bytes.
    node.data = FsNodeData::Inline(b"Xayload".to_vec());
    assert_eq!(
        metadata_bytes(&node.data),
        (7, Sha256::digest(b"Xayload").into())
    );
    node.data = FsNodeData::InitramfsRange {
        slot: 0,
        readonly_export: false,
        uid: 0,
        gid: 0,
        bytes: &[],
        content_digest: sealed(b""),
    };
    assert_eq!(metadata_bytes(&node.data), (0, Sha256::digest([]).into()));
}
