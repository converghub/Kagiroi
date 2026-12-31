//! The mount over a store image built with the package format's encoders
//! (`pkg_store::tests::build`: package `tool` with `bin/tool` and the link
//! `bin/alias` to it). Each test uses content of its own length: what was
//! checked is remembered by digest for the whole process.
use super::*;
use crate::pkg_store::tests::{Mem, build, program, update};
use std::{vec, vec::Vec};

struct Owned(StoreImage<Mem>);

impl Access for Owned {
    type Source = Mem;
    fn with<T>(
        &mut self,
        f: impl FnOnce(&mut StoreImage<Mem>) -> core::result::Result<T, StoreError>,
    ) -> core::result::Result<T, StoreError> {
        // As `with_shared` does once the provider told of a switch.
        let _ = self.0.follow();
        f(&mut self.0)
    }
}

fn mount(bytes: Vec<u8>) -> PkgTree<Owned> {
    PkgTree::new(Owned(pkg_store::open(Mem(bytes)).unwrap()))
}

fn name(text: &str) -> Name<'_> {
    Name::new(text.as_bytes()).unwrap()
}

fn tool_node(tree: &mut PkgTree<Owned>) -> NodeId {
    let package = tree.lookup(ROOT, name("tool"), Match::Exact).unwrap();
    let bin = tree.lookup(package, name("bin"), Match::Exact).unwrap();
    tree.lookup(bin, name("tool"), Match::Exact).unwrap()
}

fn listing<A: Access>(tree: &mut PkgTree<A>, directory: NodeId) -> Vec<(Vec<u8>, NodeKind)> {
    let mut names = Vec::new();
    tree.read_directory(directory, &mut |entry| {
        names.push((entry.name.to_vec(), entry.kind));
        Ok(())
    })
    .unwrap();
    names
}

#[test]
fn only_an_explicitly_absent_store_is_an_empty_read_only_tree() {
    #[derive(Default)]
    struct Unavailable {
        absent: bool,
        late_reply: bool,
    }
    impl Access for Unavailable {
        type Source = Mem;
        fn store_absent(&self) -> bool {
            self.absent
        }
        fn with<T>(
            &mut self,
            _: impl FnOnce(&mut StoreImage<Mem>) -> core::result::Result<T, StoreError>,
        ) -> core::result::Result<T, StoreError> {
            // Attaching a reader can discard the boot probe's late reply.
            if self.late_reply {
                self.absent = true;
            }
            Err(StoreError::Read)
        }
    }
    let mut tree = PkgTree::new(Unavailable::default());
    assert_eq!(tree.read_directory(ROOT, &mut |_| Ok(())), Err(Error::Io));
    assert_eq!(
        tree.lookup(ROOT, name("none"), Match::Exact),
        Err(Error::Io)
    );
    tree.access.absent = true;
    assert!(listing(&mut tree, ROOT).is_empty());
    assert_eq!(
        tree.lookup(ROOT, name("none"), Match::Exact),
        Err(Error::NotFound)
    );
    assert_eq!(
        tree.link(ROOT, ROOT, name("x"), Timestamp(0)),
        Err(Error::ReadOnly)
    );
    tree.access.absent = false;
    assert_eq!(tree.read_directory(ROOT, &mut |_| Ok(())), Err(Error::Io));
    tree.access.late_reply = true;
    assert!(listing(&mut tree, ROOT).is_empty());
}

#[test]
fn the_prefix_packages_are_a_read_only_tree() {
    let file = program(3 * 4096 + 17);
    let mut tree = mount(build(&file).bytes);
    let root = tree.root();
    assert_eq!(
        listing(&mut tree, root),
        vec![(b"tool".to_vec(), NodeKind::Directory)]
    );
    let package = tree.lookup(root, name("tool"), Match::Exact).unwrap();
    assert_eq!(tree.parent(package).unwrap(), root);
    assert_eq!(
        listing(&mut tree, package),
        vec![(b"bin".to_vec(), NodeKind::Directory)]
    );
    let bin = tree.lookup(package, name("bin"), Match::Exact).unwrap();
    assert_eq!(tree.parent(bin).unwrap(), package);
    let mut names = listing(&mut tree, bin);
    names.sort_by(|a, b| a.0.cmp(&b.0));
    assert_eq!(
        names,
        vec![
            (b"alias".to_vec(), NodeKind::Link),
            (b"tool".to_vec(), NodeKind::File)
        ]
    );
    let tool = tree.lookup(bin, name("tool"), Match::Exact).unwrap();
    // Numbers are stable: the same name gives the same node.
    assert_eq!(tree.lookup(bin, name("tool"), Match::Exact).unwrap(), tool);
    let attributes = tree.attributes(tool).unwrap();
    assert_eq!(attributes.kind, NodeKind::File);
    assert_eq!(attributes.size, file.len() as u64);
    let mode = attributes.security.posix.unwrap().mode;
    assert_eq!(mode & 0o222, 0, "nothing in the store is writable");
    assert_eq!(mode & 0o111, 0o111, "an executable entry stays executable");
    let directory = tree.attributes(bin).unwrap();
    assert_eq!(directory.security.posix.unwrap().mode, 0o555);
    let alias = tree.lookup(bin, name("alias"), Match::Exact).unwrap();
    let mut target = Vec::new();
    assert_eq!(
        tree.link_target(alias, &mut target).unwrap(),
        LinkKind::Symbolic
    );
    assert_eq!(target, b"tool");
    assert_eq!(
        tree.lookup(bin, name("missing"), Match::Exact),
        Err(Error::NotFound)
    );
    assert_eq!(
        tree.lookup(root, name("missing"), Match::Exact),
        Err(Error::NotFound)
    );
    assert_eq!(
        tree.lookup(tool, name("x"), Match::Exact),
        Err(Error::NotDirectory)
    );

    // Open (retain) checks the file; reads then come back byte for byte.
    tree.retain(tool).unwrap();
    let mut copy = vec![0u8; file.len() + 100];
    let n = tree.read(tool, Stream::Data, 0, &mut copy).unwrap();
    assert_eq!(n, file.len(), "short only at the end");
    assert_eq!(&copy[..n], &file[..]);
    let mut middle = [0u8; 10];
    assert_eq!(
        tree.read(tool, Stream::Data, 4096, &mut middle).unwrap(),
        10
    );
    assert_eq!(&middle, &file[4096..4106]);
    assert_eq!(
        tree.read(tool, Stream::Data, file.len() as u64, &mut middle)
            .unwrap(),
        0
    );
    assert_eq!(
        tree.read(bin, Stream::Data, 0, &mut middle),
        Err(Error::IsDirectory)
    );

    // Every change is refused.
    let now = Timestamp(0);
    let nobody = Security::default();
    assert_eq!(
        tree.create(bin, name("new"), Create::File, &nobody, now),
        Err(Error::ReadOnly)
    );
    assert_eq!(tree.remove(bin, name("tool"), now), Err(Error::ReadOnly));
    assert_eq!(
        tree.write(tool, Stream::Data, 0, b"x", now),
        Err(Error::ReadOnly)
    );
    assert_eq!(
        tree.resize(tool, Stream::Data, 0, now),
        Err(Error::ReadOnly)
    );
    assert_eq!(
        tree.rename(
            (bin, name("tool")),
            (bin, name("other")),
            Replace::Allowed,
            now
        ),
        Err(Error::ReadOnly)
    );
    assert!(tree.info().caps.contains(BackendCaps::READ_ONLY));
}

#[test]
fn retain_slices_keep_large_files_reachable_without_a_long_small_file_reply() {
    let width = pkg_store::CHECK_WINDOW;
    let span = 1024 * width as u64;
    for calls in 1..=16 {
        assert_eq!(windows_per_reply(span * calls), calls as usize);
        assert_eq!(windows_per_reply(span * (calls - 1) + 1), calls as usize);
    }
    assert_eq!(windows_per_reply(0), 1);
    assert_eq!(windows_per_reply(u64::MAX), 16);

    let file = program(2 * width + 119);
    let digest = Sha256Digest::of(&file);
    let mut tree = mount(build(&file).bytes);
    let node = tool_node(&mut tree);
    for _ in 0..2 {
        assert_eq!(tree.prepare_retain(node), Ok(false));
        assert_eq!(pkg_store::checked(&digest.0), None);
    }
    assert_eq!(tree.prepare_retain(node), Ok(true));
    assert_eq!(pkg_store::checked(&digest.0).unwrap().len(), 3);
    assert_eq!(tree.retain(node), Ok(()));
}

#[test]
fn preparations_restart_on_switch_and_resume_independently_by_content() {
    let old = program(pkg_store::CHECK_WINDOW + 41);
    let mut new = old.clone();
    new[16] ^= 1;
    let old_digest = Sha256Digest::of(&old);
    let new_digest = Sha256Digest::of(&new);
    let disk = build(&old).bytes;
    let mut tree = mount(disk.clone());
    assert_eq!(tree.prepare_retain(ROOT), Ok(true));
    let first = tool_node(&mut tree);
    assert_eq!(tree.prepare(first, 1), Ok(false));
    tree.access.0.source_mut().0 = update(disk, "2.0.0", &new);
    let second = tool_node(&mut tree);
    assert_ne!(first, second);
    assert_eq!(tree.prepare(second, 1), Ok(false));
    // Even the old node has to start over under the new superblock.
    assert_eq!(tree.prepare(first, 1), Ok(false));
    assert_eq!(tree.pending.len(), 2);
    assert_eq!(pkg_store::checked(&old_digest.0), None);
    assert_eq!(pkg_store::checked(&new_digest.0), None);
    assert_eq!(tree.prepare(second, 1), Ok(true));
    assert_eq!(tree.retain(second), Ok(()));
    assert!(pkg_store::checked(&new_digest.0).is_some());
    assert_eq!(pkg_store::checked(&old_digest.0), None);
    assert_eq!(tree.prepare(first, 1), Ok(true));
    assert!(tree.pending.is_empty());
    assert_eq!(tree.prepare_retain(first), Ok(true));
    assert_eq!(tree.retain(first), Ok(()));
}

#[test]
fn a_failed_read_or_a_corrupt_tail_discards_the_whole_preparation() {
    let file = program(pkg_store::CHECK_WINDOW + 71);
    let digest = Sha256Digest::of(&file);
    let built = build(&file);
    let tail = built.file_offset as usize + pkg_store::CHECK_WINDOW;
    let mut tree = mount(built.bytes.clone());
    let node = tool_node(&mut tree);
    assert_eq!(tree.prepare(node, 1), Ok(false));
    tree.access.0.source_mut().0.truncate(tail);
    assert_eq!(tree.prepare(node, 1), Err(Error::Io));
    assert!(tree.pending.is_empty());
    assert_eq!(pkg_store::checked(&digest.0), None);

    tree.access.0.source_mut().0 = built.bytes;
    assert_eq!(tree.prepare(node, 1), Ok(false));
    tree.access.0.source_mut().0[tail] ^= 1;
    assert_eq!(tree.prepare(node, 1), Err(Error::Corrupt));
    assert!(tree.pending.is_empty());
    assert_eq!(pkg_store::checked(&digest.0), None);
    assert_eq!(tree.retain(node), Err(Error::Corrupt));
    tree.access.0.source_mut().0[tail] ^= 1;
    assert_eq!(tree.prepare(node, 1), Ok(false));
    // Ordinary reads still verify the entire content before handing out bytes.
    let mut out = [0; 16];
    assert_eq!(tree.read(node, Stream::Data, 0, &mut out), Ok(16));
    assert_eq!(&out, &file[..16]);
    assert!(tree.pending.is_empty());
    assert!(pkg_store::checked(&digest.0).is_some());
}

#[test]
fn pending_checks_evict_the_oldest_prefix_without_publishing_it() {
    let file = program(pkg_store::CHECK_WINDOW + 87);
    let digest = Sha256Digest::of(&file);
    let mut tree = mount(build(&file).bytes);
    let node = tool_node(&mut tree);
    for i in 0..MAX_PENDING_CHECKS {
        let key = Sha256Digest::of(&[i as u8]);
        tree.pending.push(pkg_store::ContentCheck::new(key, 1));
    }
    assert_eq!(tree.prepare(node, 1), Ok(false));
    assert_eq!(tree.pending.len(), MAX_PENDING_CHECKS);
    assert!(tree.pending[0].matches(&Sha256Digest::of(&[1]), 1));
    assert_eq!(pkg_store::checked(&Sha256Digest::of(&[0]).0), None);
    assert_eq!(pkg_store::checked(&digest.0), None);
    assert_eq!(tree.prepare_retain(node), Ok(true));
    assert_eq!(tree.pending.len(), MAX_PENDING_CHECKS - 1);
}

#[test]
fn page_reads_share_verified_bytes_and_a_failed_refill_evicts_the_old_key() {
    let width = pkg_store::CHECK_WINDOW;
    let file = program(width + 91);
    let built = build(&file);
    let base = built.file_offset as usize;
    let mut tree = mount(built.bytes);
    let node = tool_node(&mut tree);
    tree.retain(node).unwrap();
    let mut out = [0u8; 64];
    assert_eq!(tree.read(node, Stream::Data, 0, &mut out), Ok(64));

    // Change the provider behind the checked snapshot. A second page
    // must use the private bytes, not reread unchecked source data.
    tree.access.0.source_mut().0[base + 4096] ^= 1;
    assert_eq!(tree.read(node, Stream::Data, 4096, &mut out), Ok(64));
    assert_eq!(out, file[4096..4160]);

    // An unrequested byte in the *next* window changed. Refuse the
    // entire window, including a read that only asked for its prefix.
    tree.access.0.source_mut().0[base + width + 90] ^= 1;
    let previous = out;
    assert_eq!(
        tree.read(node, Stream::Data, width as u64, &mut out),
        Err(Error::Corrupt)
    );
    assert_eq!(out, previous);
    assert_eq!(
        tree.read(node, Stream::Data, 0, &mut out),
        Err(Error::Corrupt)
    );
    tree.access.0.source_mut().0[base + 4096] ^= 1;
    tree.access.0.source_mut().0[base + width + 90] ^= 1;
    assert_eq!(
        tree.read(node, Stream::Data, width as u64 - 11, &mut out),
        Ok(out.len())
    );
    assert_eq!(out, file[width - 11..width + 53]);
    assert_eq!(tree.read(node, Stream::Data, u64::MAX, &mut out), Ok(0));
    assert_eq!(
        tree.read(node, Stream::Data, width as u64 + 90, &mut out),
        Ok(1)
    );
    assert_eq!(out[0], file[width + 90]);
}

#[test]
fn a_changed_byte_is_refused_before_the_file_is_opened_or_read() {
    let file = program(5 * 4096 + 3);
    let built = build(&file);
    let mut bytes = built.bytes;
    bytes[built.file_offset as usize + 4096 + 1] ^= 0x01;
    let mut tree = mount(bytes);
    let root = tree.root();
    let package = tree.lookup(root, name("tool"), Match::Exact).unwrap();
    let bin = tree.lookup(package, name("bin"), Match::Exact).unwrap();
    let tool = tree.lookup(bin, name("tool"), Match::Exact).unwrap();
    assert_eq!(tree.retain(tool), Err(Error::Corrupt));
    let mut out = [0u8; 16];
    assert_eq!(
        tree.read(tool, Stream::Data, 0, &mut out),
        Err(Error::Corrupt)
    );
    // Names and attributes still come from the checked index and tree.
    assert_eq!(tree.attributes(tool).unwrap().size, file.len() as u64);
}

/// An update while programs run: names give the new version at once, what is
/// open stays the version that was opened.
#[test]
fn an_update_is_seen_by_name_while_open_files_keep_their_version() {
    let versions = [
        program(6 * 4096 + 5),
        program(7 * 4096 + 5),
        program(8 * 4096 + 5),
    ];
    let mut disk = build(&versions[0]).bytes;
    let mut tree = mount(disk.clone());
    let root = tree.root();
    let find = |tree: &mut PkgTree<Owned>| {
        let package = tree.lookup(root, name("tool"), Match::Exact).unwrap();
        let bin = tree.lookup(package, name("bin"), Match::Exact).unwrap();
        (bin, tree.lookup(bin, name("tool"), Match::Exact).unwrap())
    };
    let whole = |tree: &mut PkgTree<Owned>, node| {
        let mut out = vec![0u8; 16 * 4096];
        let n = tree.read(node, Stream::Data, 0, &mut out).unwrap();
        out.truncate(n);
        out
    };
    let (old_bin, old_tool) = find(&mut tree);
    tree.retain(old_tool).unwrap();
    assert_eq!(
        find(&mut tree),
        (old_bin, old_tool),
        "no update, same nodes"
    );

    for (version, content) in [("2.0.0", &versions[1]), ("3.0.0", &versions[2])] {
        disk = update(disk, version, content);
        tree.access.0.source_mut().0 = disk.clone();
        let (_, tool) = find(&mut tree);
        assert_ne!(tool, old_tool);
        assert_eq!(&whole(&mut tree, tool), content);
        assert_eq!(whole(&mut tree, old_tool), versions[0], "still open");
        // A relative name of a program that stays in the old directory.
        assert_eq!(
            tree.lookup(old_bin, name("tool"), Match::Exact),
            Ok(old_tool)
        );
        assert_eq!(listing(&mut tree, root).len(), 1, "one version is listed");
    }
}

#[test]
fn an_update_that_cannot_be_read_leaves_the_present_version_in_use() {
    let (old, new) = (program(9 * 4096 + 5), program(10 * 4096 + 5));
    let disk = build(&old).bytes;
    let mut tree = mount(disk.clone());
    let root = tree.root();
    let package = tree.lookup(root, name("tool"), Match::Exact).unwrap();
    let mut broken = update(disk, "2.0.0", &new);
    // The new manifest is damaged; the index that names it is not.
    let at = broken.windows(7).rposition(|w| w == b"\"2.0.0\"").unwrap();
    let manifest = broken[..at]
        .windows(7)
        .rposition(|w| w == b"\"2.0.0\"")
        .unwrap();
    broken[manifest + 1] = b'9';
    tree.access.0.source_mut().0 = broken;
    assert_eq!(tree.lookup(root, name("tool"), Match::Exact), Ok(package));
    // A mount that never saw a good state says so instead of showing nothing.
    let mut bytes = build(&old).bytes;
    let at = bytes.windows(7).rposition(|w| w == b"\"1.0.0\"").unwrap();
    bytes[at + 1] = b'9';
    let mut fresh = mount(bytes);
    let root = fresh.root();
    assert_eq!(
        fresh.lookup(root, name("tool"), Match::Exact),
        Err(Error::Corrupt)
    );
}
