//! IOOS's limits over the package format's lookup (the lookup itself is
//! tested in `kagiroi_pkg_format::image_read_tests`).
use super::*;
use kagiroi_pkg_format::{
    Sha256Digest,
    generation::{Generation, GenerationPackage, Profile},
    image::{
        CurrentGeneration, GenerationRef, IMAGE_BLOCK_BYTES, ImageIndex, ObjectRef, PackageRef,
        Superblock,
    },
    manifest::{Arch, Manifest},
    tree::{Tree, TreeEntry, TreeEntryKind},
};
use std::string::ToString;
use std::{vec, vec::Vec};

pub(crate) struct Mem(pub(crate) Vec<u8>);

impl StoreSource for Mem {
    fn read_exact_at(&mut self, offset: u64, out: &mut [u8]) -> Result<(), StoreError> {
        let start = usize::try_from(offset).map_err(|_| StoreError::Read)?;
        let end = start.checked_add(out.len()).ok_or(StoreError::Read)?;
        out.copy_from_slice(self.0.get(start..end).ok_or(StoreError::Read)?);
        Ok(())
    }

    fn len(&self) -> u64 {
        self.0.len() as u64
    }
}

const MANIFEST: &str = r#"format = "kagiroi-package-v1"
name = "tool"
version = "1.0.0"
kind = "elf"
arch = "aarch64"
runtime = "linux"
apply = "next-launch"
layout = "prefix"

[source]
type = "local-dev"

[[entry]]
path = "bin/tool"
command = "tool"
"#;

const BLOCK: usize = IMAGE_BLOCK_BYTES as usize;

pub(crate) struct Built {
    pub(crate) bytes: Vec<u8>,
    pub(crate) file_offset: u64,
    index_offset: u64,
}

/// A store image with one prefix package `tool` (`bin/tool`, and the link
/// `bin/alias` to it) in the user generation and an empty system
/// generation, written with the package format's own encoders.
pub(crate) fn build(file: &[u8]) -> Built {
    let file_sha = Sha256Digest::of(file);
    let tree = Tree::new(vec![
        TreeEntry {
            path: "bin".to_string(),
            kind: TreeEntryKind::Directory,
        },
        TreeEntry {
            path: "bin/alias".to_string(),
            kind: TreeEntryKind::Symlink {
                target: "tool".to_string(),
            },
        },
        TreeEntry {
            path: "bin/tool".to_string(),
            kind: TreeEntryKind::File {
                size: file.len() as u64,
                sha256: file_sha,
                executable: true,
            },
        },
    ])
    .unwrap();
    let tree_bytes = tree.encode();
    let mut manifest = Manifest::parse_authoring(MANIFEST).unwrap();
    manifest.tree = Some(tree.digest());
    let manifest_bytes = manifest.to_canonical().unwrap().into_bytes();
    let id = Sha256Digest::of(&manifest_bytes);
    let user = Generation::new(
        Profile::User,
        1,
        None,
        vec![GenerationPackage {
            name: "tool".to_string(),
            version: "1.0.0".to_string(),
            kind: manifest.kind,
            id,
        }],
    )
    .unwrap();
    let system = Generation::new(Profile::System, 1, None, Vec::new()).unwrap();
    let user_bytes = user.to_canonical().into_bytes();
    let system_bytes = system.to_canonical().into_bytes();

    let mut bytes = vec![0u8; 2 * BLOCK];
    let mut objects = Vec::new();
    let mut file_offset = 0;
    for (i, object) in [
        file,
        &tree_bytes[..],
        &manifest_bytes[..],
        &user_bytes[..],
        &system_bytes[..],
    ]
    .into_iter()
    .enumerate()
    {
        let offset = bytes.len() as u64;
        if i == 0 {
            file_offset = offset;
        }
        bytes.extend_from_slice(object);
        bytes.resize(bytes.len().div_ceil(BLOCK) * BLOCK, 0);
        objects.push(ObjectRef {
            sha256: Sha256Digest::of(object),
            offset,
            length: object.len() as u64,
        });
    }
    let index = ImageIndex::new(
        objects,
        vec![PackageRef {
            id,
            tree: tree.digest(),
            signature: None,
        }],
        vec![
            GenerationRef {
                profile: Profile::System,
                number: 1,
                id: system.id(),
            },
            GenerationRef {
                profile: Profile::User,
                number: 1,
                id: user.id(),
            },
        ],
    )
    .unwrap()
    .encode();
    let index_offset = bytes.len() as u64;
    bytes.extend_from_slice(&index);
    bytes.resize(bytes.len().div_ceil(BLOCK) * BLOCK, 0);
    let superblock = Superblock {
        sequence: 1,
        used_blocks: (bytes.len() / BLOCK) as u64,
        index_offset,
        index_length: index.len() as u64,
        index_sha256: Sha256Digest::of(&index),
        arch: Arch::Aarch64,
        system: CurrentGeneration {
            number: 1,
            id: system.id(),
        },
        user: CurrentGeneration {
            number: 1,
            id: user.id(),
        },
    }
    .encode()
    .unwrap();
    bytes[..BLOCK].copy_from_slice(&superblock);
    Built {
        bytes,
        file_offset,
        index_offset,
    }
}

/// What a writer leaves after an update of `tool` to `version` with `file`:
/// everything of `bytes`, the new objects and index behind it, and the other
/// slot naming user generation `sequence` (the format's own encoders).
pub(crate) fn update(mut bytes: Vec<u8>, version: &str, file: &[u8]) -> Vec<u8> {
    let old = open(Mem(bytes.clone())).unwrap();
    let (slot, before, index) = (1 - old.slot(), *old.superblock(), old.index().clone());
    let tree = Tree::new(vec![
        TreeEntry {
            path: "bin".to_string(),
            kind: TreeEntryKind::Directory,
        },
        TreeEntry {
            path: "bin/tool".to_string(),
            kind: TreeEntryKind::File {
                size: file.len() as u64,
                sha256: Sha256Digest::of(file),
                executable: true,
            },
        },
    ])
    .unwrap();
    let mut manifest = Manifest::parse_authoring(&MANIFEST.replace("1.0.0", version)).unwrap();
    manifest.tree = Some(tree.digest());
    let manifest_bytes = manifest.to_canonical().unwrap().into_bytes();
    let id = Sha256Digest::of(&manifest_bytes);
    let sequence = before.sequence + 1;
    let user = Generation::new(
        Profile::User,
        sequence,
        Some(kagiroi_pkg_format::generation::PreviousGeneration {
            number: before.user.number,
            id: before.user.id,
        }),
        vec![GenerationPackage {
            name: "tool".to_string(),
            version: version.to_string(),
            kind: manifest.kind,
            id,
        }],
    )
    .unwrap();
    let mut objects = index.objects.clone();
    let record = user.to_canonical().into_bytes();
    for object in [file, &tree.encode()[..], &manifest_bytes[..], &record[..]] {
        objects.push(ObjectRef {
            sha256: Sha256Digest::of(object),
            offset: bytes.len() as u64,
            length: object.len() as u64,
        });
        bytes.extend_from_slice(object);
        bytes.resize(bytes.len().div_ceil(BLOCK) * BLOCK, 0);
    }
    let mut packages = index.packages.clone();
    packages.push(PackageRef {
        id,
        tree: tree.digest(),
        signature: None,
    });
    let mut generations = index.generations.clone();
    generations.push(GenerationRef {
        profile: Profile::User,
        number: sequence,
        id: user.id(),
    });
    let index = ImageIndex::new(objects, packages, generations)
        .unwrap()
        .encode();
    let index_offset = bytes.len() as u64;
    bytes.extend_from_slice(&index);
    bytes.resize(bytes.len().div_ceil(BLOCK) * BLOCK, 0);
    let superblock = Superblock {
        sequence,
        used_blocks: (bytes.len() / BLOCK) as u64,
        index_offset,
        index_length: index.len() as u64,
        index_sha256: Sha256Digest::of(&index),
        user: CurrentGeneration {
            number: sequence,
            id: user.id(),
        },
        ..before
    };
    bytes[slot * BLOCK..(slot + 1) * BLOCK].copy_from_slice(&superblock.encode().unwrap());
    bytes
}

pub(crate) fn program(len: usize) -> Vec<u8> {
    let mut bytes = b"\x7fELF\x02\x01\x01".to_vec();
    bytes.extend((0..len.saturating_sub(7)).map(|i| (i * 31 % 251) as u8));
    bytes
}

#[test]
fn only_the_complete_matching_content_publishes_its_window_digests() {
    let file = program(3 * CHECK_WINDOW + 37);
    let size = file.len() as u64;
    let digest = Sha256Digest::of(&file);
    let mut image = open(Mem(build(&file).bytes)).unwrap();
    let check = ContentCheck::new(digest, size);
    assert!(check.matches(&digest, size));
    assert!(!check.matches(&digest, size - 1));
    let first = check.advance(&mut image, 1).unwrap().unwrap();
    assert_eq!(first.offset, CHECK_WINDOW as u64);
    assert_eq!(checked(&digest.0), None);
    let third = first.advance(&mut image, 2).unwrap().unwrap();
    assert_eq!(third.offset, 3 * CHECK_WINDOW as u64);
    assert_eq!(checked(&digest.0), None);
    assert!(third.advance(&mut image, 1).unwrap().is_none());
    let expected = file
        .chunks(CHECK_WINDOW)
        .map(|bytes| Sha256Digest::of(bytes).0)
        .collect::<Vec<_>>();
    assert_eq!(checked(&digest.0), Some(expected));
    assert_eq!(check_content(&mut image, &digest, size), Ok(()));
    // An empty file has no object to locate. Its digest still has to match.
    assert!(matches!(
        check_content(&mut image, &digest, 0),
        Err(StoreError::Digest { .. })
    ));
    assert!(is_checked(&digest.0, size));
    assert!(!is_checked(&digest.0, 0));
}

#[test]
fn a_prefix_file_resolves_and_reads_back_in_windows() {
    let file = program(3 * image_budget::WINDOW_BYTES + 17);
    let mut store = open(Mem(build(&file).bytes)).unwrap();
    let found = store.resolve("/opt/kagiroi/pkg/tool/bin/tool").unwrap();
    assert_eq!(found.package, "tool");
    assert_eq!(found.profile, Profile::User);
    assert_eq!(found.generation, 1);
    assert_eq!(found.length, file.len() as u64);
    assert!(found.executable);
    store.verify(&found).unwrap();
    let mut copy = Vec::new();
    let mut window = vec![0u8; 4 * image_budget::WINDOW_BYTES];
    loop {
        let n = store
            .read_window(&found, copy.len() as u64, &mut window)
            .unwrap();
        if n == 0 {
            break;
        }
        assert!(n <= image_budget::WINDOW_BYTES, "one window at a time");
        copy.extend_from_slice(&window[..n]);
    }
    assert_eq!(copy, file);
}

#[test]
fn an_opened_store_follows_an_update_and_keeps_what_it_has_when_one_is_damaged() {
    let (old, new) = (program(5000), program(9001));
    let first = build(&old).bytes;
    let mut store = open(Mem(first.clone())).unwrap();
    let before = store.resolve("/opt/kagiroi/pkg/tool/bin/tool").unwrap();
    assert_eq!(store.follow(), Ok(false), "nothing changed");

    // The newer slot's index is damaged: the reader stays where it is.
    let second = update(first, "2.0.0", &new);
    let mut damaged = second.clone();
    let at = Superblock::decode(&second[BLOCK..2 * BLOCK])
        .unwrap()
        .index_offset as usize;
    damaged[at + 20] ^= 1;
    store.source_mut().0 = damaged;
    assert!(store.follow().is_err());
    assert_eq!(store.superblock().sequence, 1);
    assert_eq!(
        store.resolve("/opt/kagiroi/pkg/tool/bin/tool"),
        Ok(before.clone())
    );

    store.source_mut().0 = second;
    assert_eq!(store.follow(), Ok(true));
    assert_eq!(store.follow(), Ok(false));
    let after = store.resolve("/opt/kagiroi/pkg/tool/bin/tool").unwrap();
    assert_eq!((after.generation, after.length), (2, new.len() as u64));
    // What was found before the update still reads, from the same place.
    store.verify(&before).unwrap();
    store.verify(&after).unwrap();
}

#[test]
fn a_link_inside_the_package_is_followed() {
    let file = program(4096);
    let mut store = open(Mem(build(&file).bytes)).unwrap();
    let found = store.resolve("/opt/kagiroi/pkg/tool/bin/alias").unwrap();
    assert_eq!(found.resolved, "bin/tool");
    assert_eq!(found.length, file.len() as u64);
}

#[test]
fn only_prefix_paths_of_current_packages_resolve() {
    let mut store = open(Mem(build(&program(100)).bytes)).unwrap();
    for path in [
        "/usr/bin/tool",
        "/opt/kagiroi/pkg/tool",
        "/opt/kagiroi/pkg/tool/",
        "/opt/kagiroi/pkg//bin/tool",
    ] {
        assert_eq!(
            store.resolve(path),
            Err(StoreError::NotUnderPrefix),
            "{path}"
        );
    }
    assert_eq!(
        store.resolve("/opt/kagiroi/pkg/other/bin/tool"),
        Err(StoreError::NotInGeneration)
    );
    assert!(matches!(
        store.resolve("/opt/kagiroi/pkg/tool/bin/missing"),
        Err(StoreError::Format(_))
    ));
    assert!(matches!(
        store.resolve("/opt/kagiroi/pkg/tool/bin"),
        Err(StoreError::Format(_))
    ));
}

#[test]
fn a_changed_file_fails_verification() {
    let file = program(2 * image_budget::WINDOW_BYTES);
    let built = build(&file);
    let mut bytes = built.bytes;
    bytes[built.file_offset as usize + image_budget::WINDOW_BYTES + 3] ^= 0x40;
    let mut store = open(Mem(bytes)).unwrap();
    let found = store.resolve("/opt/kagiroi/pkg/tool/bin/tool").unwrap();
    assert_eq!(
        store.verify(&found),
        Err(StoreError::Digest {
            what: "ファイル"
        })
    );
}

#[test]
fn a_changed_index_is_refused_at_open() {
    let built = build(&program(100));
    let mut bytes = built.bytes;
    bytes[built.index_offset as usize + 20] ^= 1;
    assert!(matches!(
        open(Mem(bytes)),
        Err(StoreError::Digest { what: "索引" })
    ));
}

#[test]
fn an_image_shorter_than_its_superblock_says_is_refused() {
    let mut bytes = build(&program(100)).bytes;
    bytes.truncate(bytes.len() - BLOCK);
    assert!(matches!(
        open(Mem(bytes)),
        Err(StoreError::Inconsistent { .. })
    ));
}

/// The real store image the package tool built (Debian base utilities,
/// Claude Code and Codex). Run with
/// `KAGIROI_PKG_STORE_IMAGE=<store.img> cargo test -p ioos --lib pkg_store -- --ignored`.
#[test]
#[ignore = "needs KAGIROI_PKG_STORE_IMAGE"]
fn the_package_tool_image_serves_claude_code() {
    use std::io::{Read as _, Seek as _, SeekFrom};
    struct FileSource(std::fs::File, u64);
    impl StoreSource for FileSource {
        fn read_exact_at(&mut self, offset: u64, out: &mut [u8]) -> Result<(), StoreError> {
            self.0
                .seek(SeekFrom::Start(offset))
                .map_err(|_| StoreError::Read)?;
            self.0.read_exact(out).map_err(|_| StoreError::Read)
        }
        fn len(&self) -> u64 {
            self.1
        }
    }
    let path = std::env::var("KAGIROI_PKG_STORE_IMAGE").expect("KAGIROI_PKG_STORE_IMAGE");
    let file = std::fs::File::open(path).unwrap();
    let len = file.metadata().unwrap().len();
    let mut store = open(FileSource(file, len)).unwrap();
    let claude = store
        .resolve("/opt/kagiroi/pkg/claude-code/bin/claude")
        .unwrap();
    assert_eq!(
        claude.sha256.to_hex(),
        "50c305fcb8912851ce774429131d94ed6f84edbe3d8d0ed7a59dade5d893acc0"
    );
    assert_eq!(claude.length, 385_475_840);
    assert!(claude.executable);
    store.verify(&claude).unwrap();
    let mut head = [0u8; 4];
    store.read_window(&claude, 0, &mut head).unwrap();
    assert_eq!(&head, b"\x7fELF");
}

// --- Through the read window (abi::storage::store_pages) -------------------

use abi::storage::store_pages::{self as wire, Control};
use core::sync::atomic::{AtomicU8, Ordering};
use std::boxed::Box;

/// The client's view of a window whose provider is played here: on every
/// wait it answers a pending request from `region` the way StorageOS does
/// (the provider's own checks are tested in StorageOS).
struct FakeLink {
    control: Box<Control>,
    window: Box<[AtomicU8]>,
    region: Vec<u8>,
    requests: usize,
    longest: usize,
}

impl FakeLink {
    fn serving(region: Vec<u8>) -> Self {
        // SAFETY: every field of the control page is an atomic or a plain integer.
        let control = Box::new(unsafe { core::mem::zeroed::<Control>() });
        control.magic.store(wire::MAGIC, Ordering::Relaxed);
        control.version.store(wire::VERSION, Ordering::Relaxed);
        control
            .region_bytes
            .store(region.len() as u64, Ordering::Relaxed);
        control.state.store(wire::IDLE, Ordering::Release);
        Self {
            control,
            window: (0..wire::WINDOW_BYTES).map(|_| AtomicU8::new(0)).collect(),
            region,
            requests: 0,
            longest: 0,
        }
    }
}

impl WindowLink for FakeLink {
    fn control(&self) -> &Control {
        &self.control
    }
    fn window(&self) -> &[AtomicU8] {
        &self.window
    }
    fn begin(&mut self) {}
    fn wait(&mut self) -> bool {
        let c = &self.control;
        if c.state.load(Ordering::Acquire) != wire::REQUEST {
            return true;
        }
        let offset = c.offset.load(Ordering::Relaxed);
        let length = c.length.load(Ordering::Relaxed);
        let result = wire::check_request(offset, length, Some(self.region.len() as u64));
        if result == wire::OK {
            let at = offset as usize;
            for (dst, &src) in self
                .window
                .iter()
                .zip(&self.region[at..at + length as usize])
            {
                dst.store(src, Ordering::Relaxed);
            }
        }
        self.requests += 1;
        self.longest = self.longest.max(length as usize);
        c.result.store(result, Ordering::Relaxed);
        c.filled.store(
            if result == wire::OK { length } else { 0 },
            Ordering::Relaxed,
        );
        c.answered
            .store(c.sequence.load(Ordering::Relaxed), Ordering::Relaxed);
        c.state.store(wire::REPLY, Ordering::Release);
        true
    }
}

#[test]
fn a_store_file_is_read_and_checked_through_the_window() {
    // Larger than a window, so reads are split; checked before it is used.
    let file = program(wire::WINDOW_BYTES + image_budget::WINDOW_BYTES + 123);
    let built = build(&file);
    let source = WindowSource::attach(FakeLink::serving(built.bytes.clone())).unwrap();
    assert_eq!(source.len(), built.bytes.len() as u64);
    let mut store = open(source).unwrap();
    let found = store.resolve("/opt/kagiroi/pkg/tool/bin/tool").unwrap();
    store.verify(&found).unwrap();
    let mut copy = vec![0u8; file.len()];
    let mut at = 0usize;
    while at < copy.len() {
        let n = store
            .read_window(&found, at as u64, &mut copy[at..])
            .unwrap();
        assert!(n > 0);
        at += n;
    }
    assert_eq!(copy, file);
    let link = store.source_mut();
    assert!(
        link.link.longest <= wire::WINDOW_BYTES,
        "one window per request"
    );
    assert!(link.link.requests > 2);
}

#[test]
fn a_changed_byte_in_the_store_is_refused_before_the_file_is_used() {
    let file = program(2 * image_budget::WINDOW_BYTES);
    let built = build(&file);
    let mut bytes = built.bytes;
    bytes[built.file_offset as usize + 5] ^= 0x01;
    let mut store = open(WindowSource::attach(FakeLink::serving(bytes)).unwrap()).unwrap();
    let found = store.resolve("/opt/kagiroi/pkg/tool/bin/tool").unwrap();
    assert_eq!(
        store.verify(&found),
        Err(StoreError::Digest {
            what: "ファイル"
        })
    );
}

#[test]
fn closing_during_the_reply_copy_cannot_reopen_the_window() {
    struct Closing(FakeLink);
    impl WindowLink for Closing {
        fn control(&self) -> &Control {
            self.0.control()
        }
        fn window(&self) -> &[AtomicU8] {
            let c = self.control();
            if c.state.load(Ordering::Acquire) == wire::REPLY {
                c.state.store(wire::CLOSED, Ordering::Release);
            }
            self.0.window()
        }
        fn begin(&mut self) {}
        fn wait(&mut self) -> bool {
            self.0.wait()
        }
    }
    let mut source = WindowSource::attach(Closing(FakeLink::serving(vec![5; 4096]))).unwrap();
    let result = source.read_exact_at(0, &mut [0u8; 16]);
    assert_eq!(
        source.link.control().state.load(Ordering::Acquire),
        wire::CLOSED
    );
    assert_eq!(result, Err(StoreError::Read));
    assert_eq!(
        source.read_exact_at(0, &mut [0u8; 16]),
        Err(StoreError::Read)
    );
    assert_eq!(source.link.0.requests, 1);
}

#[test]
fn a_window_that_is_closed_or_never_served_is_not_read() {
    let never = FakeLink::serving(vec![0; 4096]);
    never.control.state.store(0, Ordering::Release);
    struct GiveUp(FakeLink);
    impl WindowLink for GiveUp {
        fn control(&self) -> &Control {
            self.0.control()
        }
        fn window(&self) -> &[AtomicU8] {
            self.0.window()
        }
        fn begin(&mut self) {}
        fn wait(&mut self) -> bool {
            false
        }
    }
    assert!(WindowSource::attach(GiveUp(never)).is_err());
    let closed = FakeLink::serving(vec![0; 4096]);
    closed.control.state.store(wire::CLOSED, Ordering::Release);
    assert!(WindowSource::attach(closed).is_err());
    // Reads past the region are refused before they are asked.
    let mut source = WindowSource::attach(FakeLink::serving(vec![7; 4096])).unwrap();
    let mut out = [0u8; 16];
    assert!(source.read_exact_at(4090, &mut out).is_err());
    source.read_exact_at(4080, &mut out).unwrap();
    assert_eq!(out, [7; 16]);
    assert_eq!(source.link.requests, 1);
}

/// Answers after `slow` looks and gives up `patience` looks after `begin`.
struct Slow {
    link: FakeLink,
    slow: usize,
    patience: usize,
    looks: usize,
}

impl WindowLink for Slow {
    fn control(&self) -> &Control {
        self.link.control()
    }
    fn window(&self) -> &[AtomicU8] {
        self.link.window()
    }
    fn begin(&mut self) {
        self.looks = 0;
    }
    fn wait(&mut self) -> bool {
        self.looks += 1;
        if self.looks > self.slow {
            self.link.wait();
        }
        self.looks <= self.patience
    }
}

fn slow_store(slow: usize) -> WindowSource<Slow> {
    WindowSource::attach(Slow {
        link: FakeLink::serving((0..4096).map(|i| (i / 16) as u8).collect()),
        slow,
        patience: 5,
        looks: 0,
    })
    .unwrap()
}

#[test]
fn every_read_waits_its_own_time() {
    // Each answer takes three of the five looks: together far more than five.
    let mut source = slow_store(3);
    let mut out = [0u8; 16];
    for row in 0..20u8 {
        source.read_exact_at(u64::from(row) * 16, &mut out).unwrap();
        assert_eq!(out, [row; 16]);
    }
}

#[test]
fn one_answer_that_came_too_late_does_not_end_the_later_reads() {
    let mut source = slow_store(usize::MAX);
    let mut out = [0u8; 16];
    assert_eq!(source.read_exact_at(16, &mut out), Err(StoreError::Read));
    // Still unanswered: the next read waits for the window, in vain.
    assert_eq!(source.read_exact_at(32, &mut out), Err(StoreError::Read));
    assert_eq!(source.link.link.requests, 0);
    // The answer comes now, to nobody. The next read is its own.
    source.link.link.wait();
    source.link.slow = 0;
    source.read_exact_at(48, &mut out).unwrap();
    assert_eq!(out, [3; 16]);
    assert_eq!(source.link.link.requests, 2);
}
