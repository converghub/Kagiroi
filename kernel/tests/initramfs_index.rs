// Exercise the same archive reader and file representations as kernel boot.
#![allow(dead_code)]
extern crate alloc;

#[path = "../src/storage/boot_files.rs"]
mod boot_files;
#[path = "../src/storage/boot_namespace.rs"]
mod boot_namespace;
#[path = "../src/storage/name_walk.rs"]
mod name_walk;
#[path = "../src/storage/path_reservations.rs"]
mod path_reservations;
use boot_files::{FsNodeData, FsNodeKind};
use boot_namespace::BootNamespace as KernelFs;

use abi::boot_archive as boot_archive_wire;
use abi::{boot_view as boot_view_wire, linux_rootfs_defaults as boot_defaults};
use sha2::{Digest, Sha256};
#[path = "../../libraryOS/linux_compat/build_support/boot_index.rs"]
mod boot_index;
#[path = "../../libraryOS/linux_compat/build_support/boot_archive.rs"]
mod catalog_producer;

fn install_archive(fs: &mut KernelFs, archive: &[u8]) {
    let catalog = catalog_producer::compile(&mut std::io::Cursor::new(archive), 0).unwrap();
    fs.nodes
        .mount_archive(
            archive.to_vec().leak(),
            catalog.leak(),
            Sha256::digest(archive).into(),
        )
        .unwrap();
}

fn append(archive: &mut Vec<u8>, name: &str, mode: u32, data: &[u8]) {
    let mut fields = [0u32; 13];
    fields[1] = mode;
    fields[6] = data.len() as u32;
    fields[11] = name.len() as u32 + 1;
    archive.extend(b"070701");
    for field in fields {
        archive.extend(format!("{field:08x}").bytes());
    }
    archive.extend(name.bytes());
    archive.push(0);
    archive.resize(archive.len().next_multiple_of(4), 0);
    archive.extend(data);
    archive.resize(archive.len().next_multiple_of(4), 0);
}

#[test]
fn shared_parent_prefixes_preserve_alias_spelling_metadata_and_last_member() {
    let mut archive = Vec::new();
    append(&mut archive, "./a//b/./f", 0o100640, b"before");
    append(&mut archive, "a/b/g", 0o120777, b"f");
    append(&mut archive, "a/beta/thing", 0o100600, b"second");
    append(&mut archive, "../a/b/../b/f", 0o100660, b"final");
    append(&mut archive, "a/b", 0o040711, b"");
    append(&mut archive, "TRAILER!!!", 0, b"");
    append(&mut archive, "never", 0o100600, b"");
    let mut fs = KernelFs::new(|_| {});
    install_archive(&mut fs, &archive);
    let keys: Vec<_> = fs
        .nodes
        .range_from("/a")
        .take_while(|(path, _)| path.starts_with("/a"))
        .map(|(path, _)| path)
        .collect();
    assert_eq!(
        keys,
        ["/a", "/a/b", "/a/b/f", "/a/b/g", "/a/beta", "/a/beta/thing"]
    );
    assert_eq!(fs.nodes.get("/a/b").unwrap().mode, 0o040711);
    assert_eq!(fs.nodes.get("/a/beta").unwrap().mode, 0o755);
    for (name, mode, kind, want) in [
        ("/a/b/f", 0o100660, FsNodeKind::File, &b"final"[..]),
        ("/a/b/g", 0o120777, FsNodeKind::Symlink, b"f"),
    ] {
        let node = fs.nodes.get(name).unwrap();
        assert_eq!((node.mode, node.kind), (mode, kind));
        let FsNodeData::InitramfsRange {
            bytes,
            content_digest,
            ..
        } = node.data
        else {
            panic!("missing archive data")
        };
        assert_eq!(bytes, want);
        assert_eq!(*content_digest, <[u8; 32]>::from(Sha256::digest(want)));
    }
}

#[test]
fn file_and_directory_retain_distinct_guest_owners() {
    let mut bytes = Vec::new();
    append(&mut bytes, "home", 0o040700, &[]);
    bytes[22..30].copy_from_slice(b"000003e8");
    bytes[30..38].copy_from_slice(b"000003e9");
    let second = bytes.len();
    append(&mut bytes, "home/key", 0o100600, b"key");
    bytes[second + 22..second + 30].copy_from_slice(b"000003ea");
    bytes[second + 30..second + 38].copy_from_slice(b"000003eb");
    append(&mut bytes, "TRAILER!!!", 0, &[]);
    let mut fs = KernelFs::new(|_| {});
    install_archive(&mut fs, &bytes);
    for (path, expected) in [("/home", (1000, 1001)), ("/home/key", (1002, 1003))] {
        let FsNodeData::InitramfsRange { uid, gid, .. } = fs.nodes.get(path).unwrap().data else {
            panic!("lost archive ownership")
        };
        assert_eq!((uid, gid), expected);
    }
}

#[test]
fn only_complete_boot_grants_delegate_the_exact_readonly_extent() {
    use sha2::{Digest, Sha256};
    let bytes = b"public bytes";
    let digest = format!("{:x}", Sha256::digest(bytes));
    let valid = format!("{digest} /assets/keyboard\n");
    for (manifest, copies, trailer, expected) in [
        (valid.clone(), 1, true, true),
        (valid.replace(&digest, &"0".repeat(64)), 1, true, false),
        (
            valid.replace("/assets/keyboard", "/assets/../assets/keyboard"),
            1,
            true,
            false,
        ),
        (
            valid.clone() + &format!("{digest} /other\n"),
            1,
            true,
            false,
        ),
        (valid.clone(), 2, true, false),
        (valid.clone(), 1, false, false),
        (valid, 0, true, false),
    ] {
        let mut image = Vec::new();
        append(&mut image, "assets/keyboard", 0o100444, bytes);
        append(&mut image, "other", 0o100644, bytes);
        append(&mut image, "unlisted", 0o100444, bytes);
        for _ in 0..copies {
            append(
                &mut image,
                "opt/kagiroi/readonly-exports-v1",
                0o100444,
                manifest.as_bytes(),
            );
        }
        if trailer {
            append(&mut image, "TRAILER!!!", 0, b"");
        }
        let mut fs = KernelFs::new(|_| {});
        install_archive(&mut fs, &image);
        let exported = |path: &str| {
            matches!(
                fs.nodes.get(path).unwrap().data,
                FsNodeData::InitramfsRange {
                    readonly_export: true,
                    ..
                }
            )
        };
        assert_eq!(exported("/assets/keyboard"), expected);
        assert!(!exported("/other"));
        assert!(!exported("/unlisted"));
        let expected_digest: [u8; 32] = Sha256::digest(bytes).into();
        let member = |path: &str| fs.nodes.get(path).unwrap().archive_file().unwrap().slot + 1;
        let id = member("/assets/keyboard");
        let other = member("/unlisted");
        let select = |n| name_walk::exported_member(&fs.nodes, n, &expected_digest);
        assert_eq!(select(id).is_ok(), expected);
        assert!(select(other).is_err());
        assert!(select(0).is_err());
        assert!(name_walk::exported_member(&fs.nodes, id, &[0; 32]).is_err());
        if expected {
            let mut replaced = select(id).unwrap().1;
            replaced.data = FsNodeData::Inline(bytes.to_vec());
            fs.nodes.insert("/assets/keyboard".into(), replaced);
            assert!(name_walk::exported_member(&fs.nodes, id, &expected_digest).is_err());
        }
    }
}

#[test]
fn archive_custodian_selects_members_without_exposing_headers_gaps_or_synthetic_nodes() {
    let mut archive = Vec::new();
    append(&mut archive, "app/main", 0o100555, b"main");
    append(&mut archive, "interp", 0o100555, b"loader");
    append(&mut archive, "TRAILER!!!", 0, &[]);
    let raw = catalog_producer::compile(&mut std::io::Cursor::new(&archive), 0).unwrap();
    let catalog = boot_archive_wire::Catalog::from_custodian_input(&raw).unwrap();
    let main = catalog.get("/app/main").unwrap();
    let interpreter = catalog.get("/interp").unwrap();
    assert_eq!(
        catalog.archived_member(main.slot, &archive),
        Some(&b"main"[..])
    );
    assert_eq!(
        catalog.archived_member(interpreter.slot, &archive),
        Some(&b"loader"[..])
    );
    assert_eq!(
        catalog.archived_member(catalog.get("/app").unwrap().slot, &archive),
        None
    );
    assert_eq!(catalog.archived_member(u32::MAX, &archive), None);
    assert_eq!(
        catalog.archived_member(main.slot, &archive[..archive.len() - 1]),
        None
    );
}

#[test]
fn an_unsealed_archive_or_out_of_bounds_catalog_installs_nothing() {
    let mut archive = Vec::new();
    append(&mut archive, "first", 0o100444, b"one");
    append(&mut archive, "second", 0o100444, b"two");
    append(&mut archive, "TRAILER!!!", 0, b"");
    let archive: &'static [u8] = archive.leak();
    let mut catalog = catalog_producer::compile(&mut std::io::Cursor::new(archive), 0).unwrap();
    let mut fs = KernelFs::new(|_| {});
    let short = &archive[..archive.len() - 1];
    let mut altered = archive.to_vec();
    let at = altered
        .windows(3)
        .position(|bytes| bytes == b"one")
        .unwrap();
    altered[at] = b'n';
    let altered = altered.leak();
    for unsealed in [short, altered] {
        assert_eq!(
            fs.nodes.mount_archive(
                unsealed,
                catalog.clone().leak(),
                Sha256::digest(unsealed).into()
            ),
            None
        );
        assert!(fs.nodes.range_from("").next().is_none());
    }
    let table = boot_archive_wire::HEADER_BYTES;
    let stride = boot_archive_wire::OFFSET_BYTES;
    let second = table + 2 * stride + boot_archive_wire::RECORD_BYTES + "/first".len();
    catalog[second..second + 8].copy_from_slice(&u64::MAX.to_le_bytes());
    assert_eq!(
        fs.nodes
            .mount_archive(archive, catalog.leak(), Sha256::digest(archive).into()),
        None
    );
    assert!(fs.nodes.range_from("").next().is_none());
}

#[test]
fn catalog_index_refuses_offsets_that_alias_or_skip_a_record() {
    let mut archive = Vec::new();
    for path in ["one", "two"] {
        append(&mut archive, path, 0o100444, b"x");
    }
    append(&mut archive, "TRAILER!!!", 0, &[]);
    let archive: &'static [u8] = archive.leak();
    let catalog = catalog_producer::compile(&mut std::io::Cursor::new(archive), 0).unwrap();
    let second = boot_archive_wire::HEADER_BYTES + boot_archive_wire::OFFSET_BYTES;
    for offset in [0u32, 1, u32::MAX] {
        let mut damaged = catalog.clone();
        damaged[second..second + 4].copy_from_slice(&offset.to_le_bytes());
        let mut fs = KernelFs::new(|_| {});
        assert!(
            fs.nodes
                .mount_archive(archive, damaged.leak(), Sha256::digest(archive).into())
                .is_none()
        );
        assert!(fs.nodes.get("/one").is_none());
    }
}
