//! Boot index (stage 5c-2a, `abi::boot_view`): the prebuilt index
//! answers every name of a synthetic archive the
//! way the public root (`storage/name_walk.rs`) and the Kernel's walk
//! for a workspace process (`namespace_path.rs`) answer it, and finds no
//! name the archive does not hold (a workspace's names are its connection's,
//! the Kernel keeps no mount route); a change of the node map sends the
//! changed names back to the Kernel. The Kernel adapter's checks are verified in its
//! sources. Host only: no guest progress is established.
#![allow(dead_code)]
extern crate alloc;

#[path = "fixtures/source_order.rs"]
mod source_order;
use source_order::in_order;
#[path = "../src/storage/boot_files.rs"]
mod boot_files;
#[path = "../src/storage/boot_index_view.rs"]
mod boot_index_view;
#[path = "../src/storage/boot_names.rs"]
mod boot_names;
#[path = "../src/storage/boot_namespace.rs"]
mod boot_namespace;
#[path = "../src/storage/name_walk.rs"]
mod name_walk;
#[path = "fixtures/namespace_path_tests.rs"]
mod namespace_path_tests;
#[path = "../src/storage/path_reservations.rs"]
mod path_reservations;
use sha2::{Digest, Sha256};

mod compat {
    pub mod linux {
        use alloc::string::{String, ToString};
        use alloc::vec::Vec;

        pub static INITRAMFS_BYTES: std::sync::LazyLock<Vec<u8>> =
            std::sync::LazyLock::new(super::super::archive);
        include!("fixtures/boot_namespace.rs");

        pub fn ensure_boot_root(fs: &mut KernelFs) {
            fs.ensure_root();
        }

        std::thread_local! {
            /// The changes this test thread made to its node maps, in order.
            /// Per thread: a boot filesystem another test builds at the same
            /// time reports its inserts on its own thread, never here.
            pub static CHANGES: core::cell::RefCell<Vec<String>> =
                const { core::cell::RefCell::new(Vec::new()) };
        }

        fn fs_nodes_changed(path: &str) {
            CHANGES.with_borrow_mut(|changes| changes.push(path.to_string()));
            if let Some(view) = super::super::view_mut() {
                boot_view_mark_change(&view, path);
            }
        }

        use crate::boot_index_view::*;

        use crate::boot_names::*;
        use crate::name_walk as retained_names;

        pub fn public(fs: &KernelFs, raw: &str, follow: bool) -> Result<(String, FsNode), isize> {
            retained_names::resolve_public(&fs.nodes, "/", raw, follow)
        }

        pub fn workspace_walk(fs: &KernelFs, raw: &str) -> Result<String, isize> {
            resolve_path_components_with_fs_mode(fs, "/", raw, false, 8, false)
        }

        pub fn names(fs: &KernelFs) -> Vec<(&str, abi::boot_view::Node<'_>)> {
            fs.nodes
                .range_from("")
                .map(|(path, node)| {
                    let (archive, uid, gid) = match node.data {
                        FsNodeData::InitramfsRange { uid, gid, .. } => (true, uid, gid),
                        FsNodeData::Inline(_) | FsNodeData::Builtin(_) => (false, 0, 0),
                    };
                    let kind = boot_view_kind(node.kind);
                    let link = match (&node.data, kind) {
                        (
                            FsNodeData::InitramfsRange { bytes, .. },
                            abi::boot_view::KIND_SYMLINK,
                        ) => *bytes,
                        (FsNodeData::Builtin(bytes), abi::boot_view::KIND_SYMLINK) => *bytes,
                        (_, abi::boot_view::KIND_SYMLINK) => match &node {
                            alloc::borrow::Cow::Borrowed(node) => node.data.as_slice(),
                            alloc::borrow::Cow::Owned(_) => {
                                unreachable!("synthetic catalog node is a directory")
                            }
                        },
                        _ => &[],
                    };
                    (
                        path,
                        abi::boot_view::Node {
                            parent: 0,
                            name: &[],
                            kind,
                            archive,
                            mode: node.mode,
                            uid,
                            gid,
                            size: node.data.len() as u64,
                            ino: 0,
                            link,
                        },
                    )
                })
                .collect()
        }

        pub fn nodes(fs: &KernelFs) -> Option<(Vec<abi::boot_view::Node<'_>>, Vec<u32>)> {
            let (nodes, missing, _) = crate::boot_index::nodes(names(fs))?;
            Some((nodes, missing))
        }

        pub fn catalog_matches(view: &abi::boot_view::View, slots: &[u8], fs: &KernelFs) -> bool {
            boot_view_catalog_matches(view, slots, &fs.nodes)
        }

        pub fn lookup_open(
            view: &abi::boot_view::View,
            index: u32,
        ) -> Result<abi::boot_view::Entry, isize> {
            boot_view_open_entry(view, index, true)
        }

        /// OPEN_NODE's check for a caller with the initial credentials.
        pub fn lookup_open_initial(
            view: &abi::boot_view::View,
            index: u32,
        ) -> Result<abi::boot_view::Entry, isize> {
            boot_view_open_entry(view, index, false)
        }
    }
}

use abi::boot_archive as boot_archive_wire;
use abi::{boot_view as boot_view_wire, linux_rootfs_defaults as boot_defaults};
#[path = "../../libraryOS/linux_compat/build_support/boot_index.rs"]
mod boot_index;
#[path = "../../libraryOS/linux_compat/build_support/boot_archive.rs"]
mod catalog_producer;

fn install_archive(fs: &mut KernelFs, archive: &'static [u8]) {
    let catalog = catalog_producer::compile(&mut std::io::Cursor::new(archive), 0).unwrap();
    fs.nodes
        .mount_archive(archive, catalog.leak(), Sha256::digest(archive).into())
        .unwrap();
}

use abi::boot_view::{self as index, Resolution};
use compat::linux::{FsNode, FsNodeData, FsNodeKind, KernelFs};

fn append(archive: &mut Vec<u8>, name: &str, mode: u32, data: &[u8], owner: u32) {
    let mut fields = [0u32; 13];
    fields[1] = mode;
    fields[2] = owner;
    fields[3] = owner + 1;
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

const D: u32 = 0o040000;
const F: u32 = 0o100000;
const L: u32 = 0o120000;

/// The archive's members (name, mode, contents).
const MEMBERS: &[(&str, u32, &str)] = &[
    (".", D | 0o755, ""),
    ("bin", L | 0o777, "usr/bin"),
    ("dev", D | 0o755, ""),
    ("dev/null", F | 0o666, ""),
    ("etc", D | 0o755, ""),
    ("etc/hosts", F | 0o644, "127.0.0.1 kagi\n"),
    ("etc/shadow", F | 0o600, "x"),
    ("etc/alternatives", D | 0o755, ""),
    ("etc/alternatives/editor", L | 0o777, "/usr/bin/vi"),
    ("etc/alternatives/pager", L | 0o777, "../../usr/bin/less"),
    ("etc/ssl", D | 0o755, ""),
    ("etc/ssl/certs", L | 0o777, "/usr/share/ca"),
    ("home", D | 0o755, ""),
    ("home/user", D | 0o700, ""),
    ("home/user/.profile", F | 0o644, "x"),
    ("lib", D | 0o755, ""),
    ("lib/ld.so", L | 0o777, "../usr/lib/ld.so"),
    ("lib64", L | 0o777, "lib"),
    ("loop", L | 0o777, "loop"),
    ("loopa", L | 0o777, "loopb"),
    ("loopb", L | 0o777, "/loopa"),
    ("chain1", L | 0o777, "chain2"),
    ("chain2", L | 0o777, "chain3"),
    ("chain3", L | 0o777, "chain4"),
    ("chain4", L | 0o777, "chain5"),
    ("chain5", L | 0o777, "chain6"),
    ("chain6", L | 0o777, "chain7"),
    ("chain7", L | 0o777, "chain8"),
    ("chain8", L | 0o777, "chain9"),
    ("chain9", L | 0o777, "etc"),
    ("dangling", L | 0o777, "/nowhere/at/all"),
    ("empty", L | 0o777, ""),
    ("toproc", L | 0o777, "/proc/self"),
    ("totmp", L | 0o777, "tmp/x"),
    ("updir", L | 0o777, "usr/../etc/.."),
    ("opt", D | 0o711, ""),
    ("opt/app", D | 0o750, ""),
    ("opt/app/run", F | 0o750, "#!"),
    ("opt/pub", D | 0o755, ""),
    ("opt/pub/read", F | 0o604, "r"),
    ("opt/pub/x-only", F | 0o711, "x"),
    ("opt/pub/sub", D | 0o751, ""),
    ("opt/pub/sub/deep", F | 0o644, "deep"),
    ("opt/pub/self", L | 0o777, "."),
    ("opt/pub/parent", L | 0o777, ".."),
    ("opt/pub/setuid", F | 0o4755, "s"),
    ("proc", D | 0o555, ""),
    ("root", D | 0o700, ""),
    ("root/secret", F | 0o600, "s"),
    ("sys", D | 0o555, ""),
    ("tmp", D | 0o1777, ""),
    ("usr", D | 0o755, ""),
    ("usr/bin", D | 0o755, ""),
    ("usr/bin/less", F | 0o755, "less"),
    ("usr/bin/vi", F | 0o755, "vi"),
    ("usr/bin/vim", L | 0o777, "vi"),
    ("usr/bin/python3", L | 0o777, "python3.11"),
    ("usr/bin/python3.11", F | 0o755, "py"),
    ("usr/lib", D | 0o755, ""),
    ("usr/lib/ld.so", F | 0o755, "ld"),
    ("usr/lib/aarch64-linux-gnu", D | 0o755, ""),
    ("usr/lib/aarch64-linux-gnu/libc.so.6", F | 0o755, "libc"),
    ("usr/lib/x.d", D | 0o755, ""),
    ("usr/lib/x.d/a-b", F | 0o644, ""),
    ("usr/lib/x.d/a.b", F | 0o644, "ab"),
    ("usr/lib/x.d/a", F | 0o644, "a"),
    ("usr/lib/x.d/\u{6728}", F | 0o644, "tree"),
    ("usr/share", D | 0o755, ""),
    ("usr/share/ca", D | 0o755, ""),
    ("usr/share/ca/root.pem", F | 0o644, "pem"),
    ("usr/share/none-x", D | 0o754, ""),
    ("usr/share/none-x/inside", F | 0o644, "i"),
    ("var", D | 0o755, ""),
    ("var/run", L | 0o777, "/run"),
    ("var/tmp", L | 0o777, "/tmp"),
    // Implicit parent directories (no member of their own).
    ("srv/data/file", F | 0o644, "f"),
    ("TRAILER!!!", 0, ""),
];

fn archive() -> Vec<u8> {
    let mut bytes = Vec::new();
    for (i, &(name, mode, data)) in MEMBERS.iter().enumerate() {
        append(&mut bytes, name, mode, data.as_bytes(), 1000 + i as u32);
    }
    bytes
}

fn inline(kind: FsNodeKind, mode: u32, data: &[u8]) -> FsNode {
    FsNode {
        kind,
        data: FsNodeData::Inline(data.to_vec()),
        mode,
    }
}

/// The boot filesystem as the Kernel sets it up: the archive, then the
/// nodes `fs_init_if_needed` adds when absent.
fn boot_fs() -> KernelFs {
    let mut fs = KernelFs::default();
    install_archive(&mut fs, &compat::linux::INITRAMFS_BYTES);
    compat::linux::ensure_boot_root(&mut fs);
    for (path, node) in [
        (
            "/lib/aarch64-linux-gnu",
            inline(FsNodeKind::Symlink, 0o777, b"/usr/lib/aarch64-linux-gnu"),
        ),
        (
            "/lib/aarch64-linux-gnu/tls",
            inline(FsNodeKind::Symlink, 0o777, b"/usr/lib/aarch64-linux-gnu"),
        ),
        ("/proc/self", inline(FsNodeKind::Dir, 0o555, &[])),
        ("/proc/self/maps", inline(FsNodeKind::File, 0o400, b"")),
        (
            "/etc/mtab",
            inline(FsNodeKind::Symlink, 0o777, b"/proc/mounts"),
        ),
        ("/usr/local", inline(FsNodeKind::Dir, 0o755, &[])),
        ("/usr/local/ssl", inline(FsNodeKind::Dir, 0o755, &[])),
        (
            "/usr/local/ssl/openssl.cnf",
            inline(FsNodeKind::File, 0o444, b"openssl_conf"),
        ),
    ] {
        if !fs.nodes.contains_key(path) {
            fs.nodes.insert(path.into(), node);
        }
    }
    fs
}

#[test]
fn image_builder_index_matches_the_archive_and_boot_defaults() {
    let raw = &compat::linux::INITRAMFS_BYTES[..];
    let mut reader = std::io::Cursor::new(raw);
    let catalog = catalog_producer::compile(&mut reader, 0).unwrap();
    let (image, slots) = catalog_producer::compile_index(&mut reader, 0, &catalog).unwrap();
    let mut fs = KernelFs::default();
    fs.nodes
        .mount_archive(raw, catalog.leak(), Sha256::digest(raw).into())
        .unwrap();
    assert_eq!(
        boot_index::encode(compat::linux::names(&fs)),
        Some((image.clone(), slots.clone()))
    );
    let view = index::View::from_slice(&image).unwrap();
    assert!(compat::linux::catalog_matches(&view, &slots, &fs));
    assert!(!compat::linux::catalog_matches(
        &view,
        &slots[..slots.len() - 1],
        &fs
    ));
    let first = view.locate(b"/opt/app/run").0.unwrap() as usize;
    let second = view.locate(b"/opt/pub/sub/deep").0.unwrap() as usize;
    let mut rebound = slots;
    for offset in 0..4 {
        rebound.swap(first * 4 + offset, second * 4 + offset);
    }
    assert!(!compat::linux::catalog_matches(&view, &rebound, &fs));
}

#[test]
fn native_loader_component_is_a_revision_bound_archived_extent() {
    use abi::{errno, rootfs};

    let mut fs = KernelFs::default();
    install_archive(&mut fs, &compat::linux::INITRAMFS_BYTES);
    let (view, _, _) = build(&fs);
    let (_, slots) = boot_index::encode(compat::linux::names(&fs)).unwrap();
    let lookup = |coordinate, name| {
        boot_index_view::public_component(view.view(), &slots, &fs.nodes, coordinate, name)
    };
    let coordinate = |entry: rootfs::PublicComponentV2| {
        (u64::from(entry.revision) << 32) | u64::from(entry.entry)
    };
    let (_, link) = lookup(rootfs::PUBLIC_COMPONENT_START_V2, "bin").unwrap();
    assert_eq!(link.bytes(), b"usr/bin");
    let (usr, _) = lookup(rootfs::PUBLIC_COMPONENT_START_V2, "usr").unwrap();
    let (bin, _) = lookup(coordinate(usr), "bin").unwrap();
    let (vi, payload) = lookup(coordinate(bin), "vi").unwrap();
    let facts = rootfs::MetadataV2::decode(payload.bytes())
        .unwrap()
        .values();
    let (name, node) = fs.nodes.archive_entry(facts.archive_member - 1).unwrap();
    assert_eq!(name, "/usr/bin/vi");
    assert_eq!(
        facts.content_digest,
        <[u8; 32]>::from(Sha256::digest(node.data.as_slice()))
    );
    assert_eq!(vi.kind, rootfs::KIND_FILE_V1);
    assert_eq!(
        lookup(rootfs::PUBLIC_COMPONENT_START_V2, "root").err(),
        Some(-errno::EACCES)
    );
    view.bump_epoch();
    assert_eq!(lookup(coordinate(bin), "vi").err(), Some(-errno::ESTALE));
}

/// A view of `fs` in a leaked buffer (the test's Kernel pages): the view,
/// its base and length.
fn build(fs: &KernelFs) -> (index::ViewMut, usize, usize) {
    let (image, _) = boot_index::encode(compat::linux::names(fs)).expect("indexable");
    let bytes = image.len();
    let buffer: &'static mut [u64] = Box::leak(vec![0u64; bytes.div_ceil(8)].into_boxed_slice());
    let out = unsafe { std::slice::from_raw_parts_mut(buffer.as_mut_ptr().cast::<u8>(), bytes) };
    out.copy_from_slice(&image);
    let base = out.as_mut_ptr();
    let view = unsafe { index::ViewMut::new(base, bytes) }.expect("view");
    (view, base as usize, bytes)
}

std::thread_local! {
    /// The view (base, length) the change hook marks, installed by the test
    /// running on this thread. A change on any other thread, such as another
    /// test's `boot_fs`, neither marks this view nor sees it.
    static INSTALLED: core::cell::Cell<Option<(usize, usize)>> =
        const { core::cell::Cell::new(None) };
}

fn view_mut() -> Option<index::ViewMut> {
    let (base, len) = INSTALLED.get()?;
    unsafe { index::ViewMut::new(base as *mut u8, len) }
}

/// Every name to try: each key, spelled several ways, and generated walks
/// over the names, `.`, `..` and absent names.
fn names(fs: &KernelFs) -> Vec<String> {
    let mut names = Vec::new();
    let keys: Vec<String> = fs
        .nodes
        .range_from("")
        .map(|(path, _)| path.to_owned())
        .collect();
    let mut parts: Vec<String> = keys
        .iter()
        .flat_map(|k| {
            k.split('/')
                .filter(|p| !p.is_empty())
                .map(String::from)
                .collect::<Vec<_>>()
        })
        .collect();
    parts.sort();
    parts.dedup();
    parts.extend([".", "..", "absent", "", "tmp", "proc", "sys", "dev"].map(String::from));
    for key in &keys {
        for spelled in [
            key.clone(),
            format!("{key}/"),
            format!("/{key}"),
            format!("{key}/."),
            format!("{key}/.."),
            format!("{key}/../{}", key.rsplit('/').next().unwrap_or("")),
            format!("{key}/absent"),
            format!("{key}/absent/.."),
            format!("{key}//."),
            key.replace('/', "/./"),
            format!("/etc/..{key}"),
            format!("/../..{key}"),
        ] {
            names.push(spelled);
        }
    }
    // Deterministic generated walks.
    let mut seed: u64 = 0x9e37_79b9_7f4a_7c15;
    for _ in 0..40_000 {
        let mut path = String::new();
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        let depth = 1 + (seed % 6) as usize;
        for level in 0..depth {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            path.push('/');
            path.push_str(&parts[(seed as usize + level) % parts.len()]);
        }
        names.push(path);
    }
    for extra in [
        "/",
        "//",
        "/.",
        "/..",
        "/proc",
        "/proc/self/maps",
        "/dev/null",
        "/sys/x",
        "/tmp",
        "/tmp/a",
        "/home/user",
        "/var/tmp/x",
        "/toproc/fd",
        "/totmp",
        "/chain1",
        "/chain1/hosts",
        "/chain2/hosts",
        "/loop",
        "/loop/x",
        "/loopa/x",
        "/dangling",
        "/empty",
        "/empty/x",
        "/srv",
        "/srv/data",
        "/srv/data/file",
        "/srv/../etc",
        "/srv/data/../../tmp/x",
        "/opt/app/run",
        "/opt/pub/x-only",
        "/opt/pub/sub/deep",
        "/opt/pub/self/read",
        "/opt/pub/parent/pub/read",
        "/usr/share/none-x/inside",
        "/root/secret",
        "/home/user/.profile",
        "/lib64/ld.so",
        "/lib/aarch64-linux-gnu/libc.so.6",
        "/lib/aarch64-linux-gnu/tls/libc.so.6",
        "/usr/local/ssl/openssl.cnf",
        "/etc/mtab",
        "/etc/ssl/certs/root.pem",
        "/etc/alternatives/pager",
        "/etc/alternatives/editor",
        "/updir/hosts",
        "/\u{6728}",
        "/usr/lib/x.d/\u{6728}",
        "relative",
        "",
        "/usr/bin/python3",
    ] {
        names.push(extra.to_string());
    }
    names
}

#[derive(Default, Debug)]
struct Tally {
    found: usize,
    errors: usize,
    deferred: usize,
}

/// The Kernel's answer for a process without a workspace (the public root)
/// and with one (its walk of the same read-only boot filesystem: the Kernel
/// keeps no mount route) agree with the index wherever it answers.
fn compare(fs: &KernelFs, view: &index::View) -> Tally {
    let mut tally = Tally::default();
    for name in names(fs) {
        for follow in [true, false] {
            let got = index::resolve(view, name.as_bytes(), follow);
            let public = compat::linux::public(fs, &name, follow);
            let walk = compat::linux::workspace_walk(fs, &name);
            match got {
                Resolution::Defer => tally.deferred += 1,
                Resolution::Found(i) => {
                    tally.found += 1;
                    let (path, node) = public
                        .as_ref()
                        .unwrap_or_else(|e| panic!("{name:?} {follow}: index found, root {e}"));
                    let mut buf = [0u8; 4096];
                    let n = view.path_into(i, &mut buf).unwrap();
                    assert_eq!(&buf[..n], path.as_bytes(), "{name:?} {follow}");
                    let e = view.entry(i).unwrap();
                    assert_eq!(e.mode, node.mode, "{name:?}");
                    assert_eq!(e.size, node.data.len() as u64, "{name:?}");
                    assert_eq!(e.ino, index::path_inode(path.as_bytes()));
                    let (archive, uid, gid) = match node.data {
                        FsNodeData::InitramfsRange { uid, gid, .. } => (true, uid, gid),
                        FsNodeData::Inline(_) | FsNodeData::Builtin(_) => (false, 0, 0),
                    };
                    assert_eq!(
                        (e.bits & index::BIT_ARCHIVE != 0, e.uid, e.gid),
                        (archive, uid, gid)
                    );
                    if node.kind == FsNodeKind::Symlink {
                        assert_eq!(view.link(i).unwrap(), node.data.as_slice(), "{name:?}");
                    }
                    assert!(walk.is_ok(), "{name:?}: the workspace walk refuses");
                    let golden = stat(path, node);
                    assert_eq!(golden, index::stat_bytes(&e), "{name:?}");
                    let retained = boot_index_view::attributes(node);
                    assert_eq!(retained, e.attributes(), "{name:?}");
                    assert_eq!(
                        golden,
                        retained.stat_bytes(index::path_inode(path.as_bytes())),
                        "{name:?}"
                    );
                    let mode = u32::from_le_bytes(golden[16..20].try_into().unwrap());
                    let nlink = u32::from_le_bytes(golden[20..24].try_into().unwrap());
                    let mut record = abi::linux_stat::Stat::new(mode, nlink, e.size as i64, e.ino);
                    record.st_uid = uid;
                    record.st_gid = gid;
                    assert_eq!(golden, record.to_le_bytes(), "{name:?}");
                }
                Resolution::Errno(errno) => {
                    tally.errors += 1;
                    assert_eq!(
                        public.as_ref().err(),
                        Some(&-(errno as isize)),
                        "{name:?} {follow}"
                    );
                    if let Err(e) = &walk {
                        assert_eq!(*e, -(errno as isize), "{name:?}: walk");
                    }
                }
            }
            // The names the Kernel answers itself never answer here.
            if ["/proc", "/sys", "/dev"]
                .iter()
                .any(|p| name == *p || name.starts_with(&format!("{p}/")))
            {
                assert_eq!(got, Resolution::Defer, "{name:?}");
            }
        }
    }
    tally
}

#[test]
fn permission_deferrals_agree_with_the_unmounted_public_root() {
    let fs = boot_fs();
    let (view, _, _) = build(&fs);
    let view = view.view();
    let mut local_denials = 0;
    for name in names(&fs) {
        for follow in [false, true] {
            let (legacy, reason) = index::resolve_explained(view, name.as_bytes(), follow);
            let moved = index::resolve_mapped(
                view,
                name.as_bytes(),
                follow,
                index::MAP_FLAG_NO_WORKSPACE_SCOPE_V1,
            );
            if moved == legacy {
                continue;
            }
            assert_eq!(reason, Some(index::DeferReason::Permission), "{name:?}");
            assert_eq!(
                moved,
                Resolution::Errno(abi::errno::EACCES as u16),
                "{name:?}"
            );
            assert_eq!(
                compat::linux::public(&fs, &name, follow).err(),
                Some(-abi::errno::EACCES),
                "{name:?}"
            );
            local_denials += 1;
        }
    }
    assert!(local_denials > 0);
}

/// Independent byte-level oracle for both mapped and retained nodes.
fn stat(path: &str, node: &FsNode) -> [u8; 128] {
    let mut mode = node.mode;
    if mode == 0 {
        mode = 0o755;
    }
    let kind_bits = match node.kind {
        FsNodeKind::Dir => 0o040000u32,
        FsNodeKind::File => 0o100000,
        FsNodeKind::Symlink => 0o120000,
    };
    let size = node.data.len() as i64;
    let (uid, gid) = match node.data {
        FsNodeData::InitramfsRange { uid, gid, .. } => (uid, gid),
        FsNodeData::Inline(_) | FsNodeData::Builtin(_) => (0, 0),
    };
    let mut st = [0u8; 128];
    st[0..8].copy_from_slice(&1u64.to_le_bytes());
    st[8..16].copy_from_slice(&index::path_inode(path.as_bytes()).to_le_bytes());
    st[16..20].copy_from_slice(&((mode & !0o170000) | kind_bits).to_le_bytes());
    st[20..24].copy_from_slice(
        &(if node.kind == FsNodeKind::Dir {
            2u32
        } else {
            1
        })
        .to_le_bytes(),
    );
    st[24..28].copy_from_slice(&uid.to_le_bytes());
    st[28..32].copy_from_slice(&gid.to_le_bytes());
    st[48..56].copy_from_slice(&size.to_le_bytes());
    st[56..60].copy_from_slice(&4096i32.to_le_bytes());
    st[64..72].copy_from_slice(&((size + 511) / 512).to_le_bytes());
    st
}

fn found(view: &index::View, name: &str) -> bool {
    matches!(
        index::resolve(view, name.as_bytes(), true),
        Resolution::Found(_)
    )
}

fn deferred(view: &index::View, name: &str) -> bool {
    index::resolve(view, name.as_bytes(), true) == Resolution::Defer
}

#[test]
fn the_index_answers_every_name_as_the_public_root_and_never_where_routing_differs() {
    let fs = boot_fs();
    let (view, _, _) = build(&fs);
    let tally = compare(&fs, view.view());
    eprintln!("boot index on the synthetic archive: {tally:?}");
    // Most names are answered here, not sent back.
    assert!(tally.found > 5_000 && tally.errors > 5_000, "{tally:?}");
    let v = view.view();
    for name in [
        "/lib64/ld.so",
        "/chain2/hosts",
        "/srv/data/file",
        "/opt/pub/self/read",
        "/opt/pub/parent/pub/read",
        "/etc/ssl/certs/root.pem",
        "/lib/aarch64-linux-gnu/libc.so.6",
        "/usr/lib/x.d/\u{6728}",
    ] {
        assert!(found(v, name), "{name}");
    }
    // Nine links, a non-searchable directory, a file the archive does not
    // back, the Kernel's proc, a relative name.
    for name in [
        "/chain1/hosts",
        "/home/user/.profile",
        "/usr/share/none-x/inside",
        "/opt/app/run",
        "/usr/local/ssl/openssl.cnf",
        "/toproc/fd",
        "/proc/self/maps",
        "relative",
    ] {
        assert!(deferred(v, name), "{name}");
    }
    assert_eq!(
        index::resolve(v, b"/etc/hosts/x", true),
        Resolution::Errno(20)
    );
    assert_eq!(index::resolve(v, b"/absent", true), Resolution::Errno(2));
}

#[test]
fn every_change_of_the_node_map_sends_its_names_back_to_the_kernel() {
    let mut fs = boot_fs();
    // Removing an overlay makes the catalog name visible again. Readers of
    // the old index must still stop at the mark for that name.
    fs.nodes.insert(
        "/usr/local/ssl/openssl.cnf".into(),
        inline(FsNodeKind::File, 0o644, b"overlay"),
    );
    let (view, base, len) = build(&fs);
    INSTALLED.set(Some((base, len)));
    compat::linux::CHANGES.with_borrow_mut(Vec::clear);
    let file = |data: &[u8]| inline(FsNodeKind::File, 0o644, data);
    fs.nodes.insert("/usr/lib/new.so".into(), file(b"new"));
    fs.nodes
        .insert("/etc/hosts".into(), file(b"replaced hosts"));
    fs.nodes
        .insert("/usr/bin".into(), inline(FsNodeKind::Dir, 0o700, &[]));
    fs.nodes
        .insert("/opt/pub/sub/deep".into(), file(b"replaced"));
    fs.nodes.insert("/srv/x/y".into(), file(b"y"));
    fs.nodes
        .insert("/usr/share/ca".into(), file(b"no longer a directory"));
    fs.nodes.remove("/usr/local/ssl/openssl.cnf");
    fs.nodes.insert("/weird//key".into(), file(b"k"));
    fs.nodes.insert("/tmp/made".into(), file(b"t"));
    let changes = compat::linux::CHANGES.with_borrow(Clone::clone);
    INSTALLED.set(None);
    assert_eq!(
        changes,
        [
            "/usr/lib/new.so",
            "/etc/hosts",
            "/usr/bin",
            "/opt/pub/sub/deep",
            "/srv/x/y",
            "/usr/share/ca",
            "/usr/local/ssl/openssl.cnf",
            "/weird//key",
            "/tmp/made",
        ]
        .map(str::to_string)
    );
    // The index is unchanged; the marks make it agree with the changed map.
    let tally = compare(&fs, view.view());
    eprintln!("boot index after the changes: {tally:?}");
    assert!(tally.found > 1_000, "{tally:?}");
    let v = view.view();
    for name in [
        "/usr/lib/new.so",
        "/etc/hosts",
        "/usr/bin/vi",
        "/opt/pub/sub/deep",
        "/srv/x",
        "/usr/share/ca/root.pem",
        "/usr/local/ssl/openssl.cnf",
        "/etc/ssl/certs/root.pem",
        "/weird",
    ] {
        assert!(deferred(v, name), "{name}");
    }
    assert!(found(v, "/usr/lib/ld.so"));
    assert!(found(v, "/srv/data/file"));
}

fn kernel_source(path: &str) -> String {
    std::fs::read_to_string(format!("{}/src/{path}", env!("CARGO_MANIFEST_DIR"))).unwrap()
}

fn compact(source: &str) -> String {
    source.chars().filter(|c| !c.is_whitespace()).collect()
}

fn between<'a>(source: &'a str, start: &str, end: &str) -> &'a str {
    let (_, rest) = source
        .split_once(start)
        .unwrap_or_else(|| panic!("missing start marker: {start}"));
    rest.split_once(end)
        .unwrap_or_else(|| panic!("missing end marker: {end}"))
        .0
}

fn ordered(source: &str, needles: &[&str]) {
    let mut at = 0;
    for needle in needles {
        let found = source[at..]
            .find(needle)
            .unwrap_or_else(|| panic!("missing or out of order: {needle}"));
        at += found + needle.len();
    }
}

#[test]
fn only_regular_archive_files_lend_their_digest_slot_and_export_grant() {
    let mut node = FsNode {
        kind: FsNodeKind::File,
        mode: 0o755,
        data: FsNodeData::InitramfsRange {
            slot: 7,
            bytes: b"abc",
            content_digest: &[9; 32],
            uid: 0,
            gid: 0,
            readonly_export: true,
        },
    };
    let file = node.public_executable("/bin/ok").unwrap();
    assert_eq!(file.slot, 7);
    assert_eq!(file.bytes, b"abc");
    assert_eq!(*file.content_digest, [9; 32]);
    assert!(file.readonly_export);
    let FsNodeData::InitramfsRange {
        readonly_export, ..
    } = &mut node.data
    else {
        unreachable!()
    };
    *readonly_export = false;
    assert!(!node.archive_file().unwrap().readonly_export);
    let denied = |node: &FsNode, path: &str| {
        assert_eq!(
            node.public_executable(path).err(),
            Some(-abi::errno::EACCES)
        );
    };
    denied(&node, "/tmp");
    denied(&node, "/tmp/ok");
    for mode in [0o754, 0o751, 0o2755, 0o4755] {
        node.mode = mode;
        denied(&node, "/bin/ok");
    }
    node.mode = 0o755;
    for kind in [FsNodeKind::Dir, FsNodeKind::Symlink] {
        node.kind = kind;
        assert_eq!(node.archive_file().err(), Some(-abi::errno::EACCES));
    }
    node.kind = FsNodeKind::File;
    for data in [
        FsNodeData::Builtin(b"abc"),
        FsNodeData::Inline(b"abc".to_vec()),
    ] {
        node.data = data;
        assert_eq!(node.archive_file().err(), Some(-abi::errno::EACCES));
        denied(&node, "/bin/ok");
    }
}

#[test]
fn public_root_open_and_stat_use_one_captured_path() {
    in_order(
        "storage/boot_open.rs",
        "fn raw_name_call(",
        &[
            "public && !request.valid_public()",
            "read_user_cstr(tf.x(1), 4096)",
            "lookup(pid, fd, &raw, follow)",
        ],
    );
    let root = kernel_source("storage/boot_open.rs");
    assert_eq!(root.matches("read_user_cstr(").count(), 1);
}

#[test]
fn retained_node_and_mapped_entry_share_rules_without_synthesizing_permissions() {
    use index::{O_CREAT, O_DIRECTORY, O_EXCL, O_TRUNC};
    for kind in [FsNodeKind::Dir, FsNodeKind::File, FsNodeKind::Symlink] {
        for mode in [0, 0o600, 0o007, 0o170755] {
            let node = FsNode {
                kind,
                mode,
                data: FsNodeData::Inline(vec![0xa5; 513]),
            };
            let facts = boot_index_view::attributes(&node);
            let ino = index::path_inode(b"/node");
            assert_eq!(facts.stat_bytes(ino), stat("/node", &node));
            let raw = index::HeldNodeV1 {
                attributes: facts,
                inode: ino,
            }
            .to_bytes();
            let held = index::HeldNodeV1::from_bytes(&raw).unwrap();
            let projected = held.attributes.stat_bytes(held.inode);
            let expected = stat("/node", &node);
            assert_eq!(projected, expected);
            assert_eq!(
                abi::linux_statx::from_stat(&projected),
                abi::linux_statx::from_stat(&expected)
            );
            for requested in 0..=7u64 {
                assert_eq!(
                    facts.access_allows(requested),
                    requested & 2 == 0 && requested & u64::from(mode) == requested
                );
            }
            for flags in [
                0,
                1,
                2,
                3,
                O_DIRECTORY,
                O_TRUNC,
                O_CREAT | O_EXCL,
                O_DIRECTORY | O_TRUNC,
            ] {
                let basic = match kind {
                    FsNodeKind::Symlink => Some(40),
                    FsNodeKind::File if flags & O_DIRECTORY != 0 => Some(20),
                    _ => None,
                };
                let initial = basic.or_else(|| {
                    if flags & (O_CREAT | O_EXCL) == O_CREAT | O_EXCL {
                        Some(17)
                    } else if kind == FsNodeKind::Dir {
                        (flags & 3 != 0).then_some(21)
                    } else {
                        (flags & (3 | O_TRUNC) != 0).then_some(30)
                    }
                });
                assert_eq!(facts.open_refusal(flags), basic);
                assert_eq!(facts.open_refusal_initial(flags), initial);
            }
        }
    }
    for (mode, flags, allowed) in [
        (7, 0x300, true),
        (8, 0, false),
        (1, 0x1000, false),
        (1, 1 << 40, false),
        (1 << 40, 0, false),
    ] {
        assert_eq!(index::valid_access_request(mode, flags), allowed);
    }
    assert_eq!(index::STAT_FLAGS, 0x100 | 0x800 | 0x1000 | 0x6000);
}

#[test]
fn indexed_open_requires_searchable_unmarked_ancestors() {
    let fs = boot_fs();
    let (marked, _, _) = build(&fs);
    let view = marked.view();
    let locate = |path: &[u8]| view.locate(path).0.unwrap();
    let visible = locate(b"/opt/pub/sub/deep");
    let elsewhere = locate(b"/usr/bin/vi");
    assert_eq!(
        compat::linux::lookup_open(view, visible),
        Ok(view.entry(visible).unwrap())
    );
    assert_eq!(
        compat::linux::lookup_open(view, locate(b"/opt/app/run")),
        Err(-abi::errno::EACCES)
    );
    // The initial root searches every directory (stage 5c-3); a mark still
    // sends the open back.
    let private = locate(b"/opt/app/run");
    assert_eq!(
        compat::linux::lookup_open_initial(view, private),
        Ok(view.entry(private).unwrap())
    );
    let ancestor = locate(b"/opt/pub");
    marked.mark(ancestor, index::MARK_MISSING);
    assert!(compat::linux::lookup_open(view, visible).is_ok());
    marked.mark(ancestor, index::MARK_SELF);
    assert_eq!(
        compat::linux::lookup_open(view, visible),
        Err(-abi::errno::ESTALE)
    );
    assert!(compat::linux::lookup_open(view, elsewhere).is_ok());
    marked.mark(0, index::MARK_SELF);
    assert_eq!(
        compat::linux::lookup_open(view, elsewhere),
        Err(-abi::errno::ESTALE)
    );
    assert_eq!(
        compat::linux::lookup_open_initial(view, private),
        Err(-abi::errno::ESTALE)
    );
}

#[test]
fn an_open_by_index_checks_the_caller_flags_and_node_before_it_installs() {
    in_order(
        "storage/boot_view_runtime.rs",
        "fn open_node(",
        &[
            "let creds = credential_custody::ids(pid);",
            "let initial = creds == Default::default();",
            "flags & !allowed != 0",
            "let p = admitted_view(pid)?;",
            "p.open(&FS.lock().nodes, index, flags, !initial)?",
            "if initial { boot_open::Access::Initial(creds) } else { boot_open::Access::Public }",
            "boot_open::install(pid, path.to_string(), node, flags, access)",
        ],
    );
    in_order(
        "storage/published_boot_index.rs",
        "pub(crate) fn open(",
        &[
            "boot_view_open_entry(self.pages.view(), index, public)?",
            "wire::open_refusal(&entry, flags)",
            "public && entry.kind != wire::KIND_DIR && entry.bits & wire::BIT_ARCHIVE == 0",
            "self.node(nodes, index).ok_or(-ESTALE)",
        ],
    );
    // A filter, a changed root or a shared filesystem context is not admitted.
    in_order(
        "storage/boot_view_runtime.rs",
        "fn admitted_view(",
        &[
            "admitted(pid)?;",
            "window(pid, p).is_none()",
            "return Err(-abi::errno::EPERM);",
        ],
    );
    in_order(
        "storage/boot_view_runtime.rs",
        "fn admitted(pid",
        &[
            "call_filter_active::installed(pid)",
            "directory_context::jailed(pid)",
            "state.fs.lock().cross_group;",
            "if shared_root ||",
            "call_filter_active::group_filtered(states.values(), state)",
            "workspace_runtime::stale(pid, scope)",
        ],
    );
    in_order(
        "storage/boot_view_runtime.rs",
        "fn map(",
        &[
            "admitted(pid)?",
            "map_window(pid, p)?",
            "if let Err(errno) = admitted(pid) {",
            "revoke_address_space(pid);",
        ],
    );
    in_order(
        "memory/boot_catalog_pages.rs",
        "pub(crate) fn map(",
        &[
            "owner.max_prot = PROT_READ;",
            "shared_mapping_install::map_pinned_alias(origin, 0, owner, &self.frames, maps)",
        ],
    );
    // A filter and a changed root remove the index from the address space.
    in_order(
        "proc/filter_program_install.rs",
        "fn commit_program(",
        &[
            "active::append_program(",
            "drop(states);",
            "crate::storage::boot_view_runtime::revoke_address_space(pid);",
        ],
    );
    in_order(
        "proc/directory_context.rs",
        "fn narrow_directory(",
        &[
            "Arc::ptr_eq(&task.fs, &state.fs)",
            "holders.push(tid);",
            "state.fs.lock().narrow_root(group_threads)?;",
            "tag_jailed(tid);",
            "drop(states);",
            "revoke(tid);",
        ],
    );
    let jail = compact(&kernel_source("cap/credential_custody.rs"));
    assert!(jail.contains("TASKS.narrow_directory(pid,boot_view_runtime::revoke_address_space)"));
    // Every change of the node map is reported before it is made, and the
    // archive is measured before it is mounted.
    in_order(
        "storage/boot_files.rs",
        "pub fn insert(",
        &["(self.on_change)(", "self.changes.insert("],
    );
    in_order(
        "storage/boot_namespace.rs",
        "pub(crate) fn initialize() {",
        &[
            "let digest = crate::cap::sha256_accel::digest(archive);",
            "fs.nodes.mount_archive(archive, catalog, digest)",
            "publish(index, slots, &fs.nodes, &overrides);",
            "FS_INIT.store(true",
        ],
    );
}

#[test]
fn restricted_base_requires_the_mapped_view_and_the_held_archive_identity() {
    in_order(
        "storage/boot_view_runtime.rs",
        "fn directory_base(",
        &[
            "admitted_view(pid)?",
            "flags != wire::MAP_FLAG_NO_WORKSPACE_SCOPE_V1",
            "with_fds(pid, |fds| fds.held_directory(fd).cloned())",
            "directory.content || !FS.lock().nodes.retains_archive_node(",
            "admitted(pid)?;",
            "view.epoch() != now",
            "window(pid, p).is_none()",
            "io_copy::write_current(",
        ],
    );
}

#[test]
fn boot_archive_custody_requires_the_exact_initial_service_and_live_binding() {
    let source = kernel_source("storage/boot_view_runtime.rs");
    let adapter = compact(between(&source, "fn archive_input(", "\n}"));
    ordered(
        &adapter,
        &[
            "admitted(pid)?;",
            "if!initialized()",
            "endpoint::lock()?",
            "ifpid!=server",
            "::select_member(pid,source)?",
            "};crate::boot_archive_backing::map_member(origin,bytes,",
        ],
    );
    let native = kernel_source("boot_archive_backing.rs");
    let input = compact(native.split_once("pub(crate) fn select_member(").unwrap().1);
    ordered(
        &input,
        &[
            "current_execution_generation_record_observation_for_pid_exact(pid)",
            "record.ordered_pair_identities_exact()",
            "owner.full_pid()!=pid",
            "orchestrator.full_pid()!=crate::storage::ORCHESTRATOROS_PID",
            "owner.root()!=origin.root",
            "aarch_initial_generation_pair_execution_gate_allows_exact_v1(pid,record",
            "with_production_execution_lifecycle_binding_for_endpoint_exact_v1(",
            "binding.endpoint_root==origin.root",
            "binding.endpoint_address_revision==origin.address_revision",
            ".archived_member(slot,bytes)",
            "MAX_ARCHIVE_WINDOW_BYTES_V3",
            "start.checked_add(length)",
            "bytes.get(start..end)",
            "map_shared_read_only_file(origin,0,length,abi::linux_memory::PROT_READ,range,0,false,)",
        ],
    );
    let entry = compact(between(&source, "pub(crate) fn syscall(", "\n}"));
    assert!(entry.contains("wire::OP_ARCHIVE_MAP_MEMBER_V3ifa[4]|a[5]==0"));
    assert!(entry.contains("archive_input(pid,a[1],a[2],a[3])"));
    assert!(!entry.contains("ARCHIVE_INPUT_BYTES_V1"));
    assert_eq!(
        abi::native_scope::native_class_of_call_v1(
            abi::syscall::SYS_EXO_BOOT_VIEW_V1,
            &[abi::boot_view::OP_ARCHIVE_MAP_MEMBER_V3, 0, 0, 0, 0, 0],
        ),
        abi::native_scope::NATIVE_CLASS_SERVICE_V1,
    );
}
