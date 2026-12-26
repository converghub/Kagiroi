use super::*;
use crate::{name::Name, node::DeviceNumber};
use std::{format, string::String};

const T0: Timestamp = Timestamp(1_000);
const T1: Timestamp = Timestamp(2_000);
const ID: [u8; 16] = [7; 16];

fn name(text: &str) -> Name<'_> {
    Name::new(text.as_bytes()).unwrap()
}

fn fresh(pages: u32) -> Volume<RamDevice> {
    Volume::format(RamDevice::new(pages), ID, T0).unwrap()
}

fn remount<D: PageDevice>(mut volume: Volume<D>) -> Volume<D> {
    volume.sync().unwrap();
    Volume::mount(volume.into_device()).unwrap()
}

fn make<D: PageDevice>(
    volume: &mut Volume<D>,
    dir: NodeId,
    text: &str,
    what: Create<'_>,
) -> NodeId {
    volume
        .create(dir, name(text), what, &Security::default(), T0)
        .unwrap()
}

fn put<D: PageDevice>(volume: &mut Volume<D>, dir: NodeId, text: &str, bytes: &[u8]) -> NodeId {
    let node = make(volume, dir, text, Create::File);
    volume.write(node, Stream::Data, 0, bytes, T0).unwrap();
    node
}

fn get<D: PageDevice>(volume: &mut Volume<D>, node: NodeId) -> Vec<u8> {
    let size = volume.attributes(node).unwrap().size as usize;
    let mut out = vec![0; size + 7];
    let count = volume.read(node, Stream::Data, 0, &mut out).unwrap();
    assert_eq!(count, size);
    out.truncate(count);
    out
}

fn find<D: PageDevice>(volume: &mut Volume<D>, dir: NodeId, text: &str) -> Result<NodeId> {
    volume.lookup(dir, name(text), Match::Exact)
}

/// Everything a caller can observe, as sorted lines.
fn dump<D: PageDevice>(volume: &mut Volume<D>) -> Vec<String> {
    fn walk<D: PageDevice>(volume: &mut Volume<D>, dir: NodeId, path: &str, out: &mut Vec<String>) {
        let mut entries = Vec::new();
        volume
            .read_directory(dir, &mut |entry| {
                entries.push((entry.name.to_vec(), entry.node, entry.kind));
                Ok(())
            })
            .unwrap();
        for (label, node, kind) in entries {
            let path = format!("{path}/{}", String::from_utf8_lossy(&label));
            let attributes = volume.attributes(node).unwrap();
            assert_eq!(attributes.kind, kind);
            let posix = attributes.security.posix.unwrap();
            let body = match kind {
                NodeKind::File => format!("{:02x?}", digest(&[&get(volume, node)])),
                NodeKind::Link => {
                    let mut target = Vec::new();
                    let link = volume.link_target(node, &mut target).unwrap();
                    format!("{link:?} {target:?}")
                }
                _ => String::new(),
            };
            out.push(format!(
                "{path} {kind:?} node={} mode={:o} uid={} links={} size={} mtime={} {body}",
                node.0,
                posix.mode,
                posix.uid,
                attributes.links,
                attributes.size,
                attributes.times.modified.0
            ));
            if kind == NodeKind::Directory {
                walk(volume, node, &path, out);
            }
        }
    }
    let mut out = Vec::new();
    let root = volume.root();
    walk(volume, root, "", &mut out);
    out
}

fn pattern(seed: u8, len: usize) -> Vec<u8> {
    (0..len)
        .map(|i| seed.wrapping_add((i % 251) as u8))
        .collect()
}

/// The stored tree length is tracked exactly, and no page has two owners.
fn assert_consistent<D: PageDevice>(volume: &Volume<D>) {
    let mut encoded = Writer::default();
    volume.state.encode(&mut encoded);
    assert_eq!(encoded.0.len(), volume.state.bytes);
    assert_eq!(State::decode(&encoded.0).unwrap(), volume.state);
    let mapped: Vec<u32> = volume.state.mapped_pages().collect();
    let mut unique = mapped.clone();
    unique.sort_unstable();
    unique.dedup();
    assert_eq!(unique.len(), mapped.len());
    let data = volume.geometry.total_pages - volume.geometry.data_start();
    assert_eq!(
        volume.free_pages as usize + mapped.len() + volume.deferred.len(),
        data as usize
    );
    for page in mapped.iter().chain(&volume.deferred) {
        assert!(volume.used.get(*page));
    }
}

#[test]
fn a_tree_of_every_node_kind_survives_a_remount_unchanged() {
    let mut volume = fresh(256);
    let root = volume.root();
    let home = make(&mut volume, root, "home", Create::Directory);
    let user = make(&mut volume, home, "dawn", Create::Directory);
    let big = pattern(3, 3 * PAGE + 123);
    let file = put(&mut volume, user, "notes.txt", &big);
    make(&mut volume, user, "empty", Create::File);
    make(&mut volume, user, "pipe", Create::Fifo);
    make(&mut volume, user, "sock", Create::Socket);
    make(
        &mut volume,
        user,
        "latest",
        Create::Link(LinkKind::Symbolic, b"notes.txt"),
    );
    make(
        &mut volume,
        user,
        "junction",
        Create::Link(LinkKind::Reparse(0xa000_0003), b"\\??\\C:\\x"),
    );
    volume.link(file, home, name("same-notes"), T1).unwrap();
    volume
        .set_attributes(
            file,
            &AttributeChange {
                posix: Some(Posix {
                    uid: 1000,
                    gid: 1000,
                    mode: 0o640,
                }),
                modified: Some(Timestamp(-5)),
                ..Default::default()
            },
            T1,
        )
        .unwrap();
    assert_consistent(&volume);
    let before = dump(&mut volume);
    assert_eq!(before.len(), 9);

    let mut volume = remount(volume);
    assert_eq!(dump(&mut volume), before);
    assert_consistent(&volume);
    let again = find(&mut volume, home, "same-notes").unwrap();
    assert_eq!(again, file);
    assert_eq!(get(&mut volume, again), big);
    let attributes = volume.attributes(file).unwrap();
    assert_eq!(attributes.links, 2);
    assert_eq!(attributes.times.modified, Timestamp(-5));
    assert_eq!(attributes.times.changed, T1);
    assert_eq!(attributes.times.created, T0);
    assert_eq!(volume.id(), ID);
}

#[test]
fn changes_made_after_the_last_sync_are_absent_after_a_remount() {
    let mut volume = fresh(256);
    let root = volume.root();
    let kept = put(&mut volume, root, "kept", b"first");
    volume.sync().unwrap();
    let committed = dump(&mut volume);

    volume
        .write(kept, Stream::Data, 0, b"SECOND and longer", T1)
        .unwrap();
    put(&mut volume, root, "lost", &pattern(1, 2 * PAGE));
    volume.remove(root, name("kept"), T1).unwrap();
    assert_ne!(dump(&mut volume), committed);

    let mut volume = Volume::mount(volume.into_device()).unwrap();
    assert_eq!(dump(&mut volume), committed);
    assert_eq!(get(&mut volume, kept), b"first");
    assert_consistent(&volume);
}

#[test]
fn holes_read_as_zero_and_a_shortened_file_never_shows_its_old_bytes_again() {
    let mut volume = fresh(256);
    let root = volume.root();
    let file = make(&mut volume, root, "sparse", Create::File);
    volume
        .write(file, Stream::Data, 5 * PAGE as u64 + 10, b"tail", T0)
        .unwrap();
    let free = volume.info().free_bytes;
    let mut expected = vec![0; 5 * PAGE + 10];
    expected.extend_from_slice(b"tail");
    assert_eq!(get(&mut volume, file), expected);
    // Only the one written page is stored.
    assert_eq!(volume.state.mapped_pages().count(), 1);

    volume
        .write(file, Stream::Data, 0, &pattern(9, PAGE + 100), T0)
        .unwrap();
    volume
        .resize(file, Stream::Data, PAGE as u64 + 40, T1)
        .unwrap();
    volume
        .resize(file, Stream::Data, 2 * PAGE as u64, T1)
        .unwrap();
    let mut expected = pattern(9, PAGE + 40);
    expected.resize(2 * PAGE, 0);
    assert_eq!(get(&mut volume, file), expected);
    let mut volume = remount(volume);
    assert_eq!(get(&mut volume, file), expected);
    assert_eq!(
        volume.info().free_bytes,
        free + PAGE as u64 - 2 * PAGE as u64
    );

    let mut past = [1u8; 8];
    assert_eq!(
        volume.read(file, Stream::Data, 2 * PAGE as u64, &mut past),
        Ok(0)
    );
    assert_eq!(
        volume.read(file, Stream::Named(b"rsrc"), 0, &mut past),
        Err(Error::NotSupported)
    );
}

#[test]
fn ordinary_sparse_seek_reports_logical_offsets_without_changing_contents() {
    let mut volume = fresh(128);
    let root = volume.root();
    let file = make(&mut volume, root, "sparse", Create::File);
    let page = PAGE as u64;
    let length = 4 * page + 13;
    volume.resize(file, Stream::Data, length, T0).unwrap();
    volume
        .write(file, Stream::Data, 2 * page + 5, b"abc", T1)
        .unwrap();
    let before = dump(&mut volume);
    let free = volume.info().free_bytes;
    for (offset, want_data, expected) in [
        (1, true, Some(2 * page)),
        (1, false, Some(1)),
        (2 * page + 5, true, Some(2 * page + 5)),
        (2 * page, false, Some(3 * page)),
        (3 * page, true, None),
        (length - 1, false, Some(length - 1)),
        (length, false, None),
    ] {
        assert_eq!(
            volume.seek_file_extent(file, offset, want_data),
            Ok(expected)
        );
    }
    assert_eq!(dump(&mut volume), before);
    assert_eq!(volume.info().free_bytes, free);
}

#[test]
fn ordinary_rename_of_two_names_for_one_file_keeps_the_namespace() {
    let mut volume = fresh(128);
    let root = volume.root();
    let file = put(&mut volume, root, "one", b"ordinary");
    volume.link(file, root, name("two"), T1).unwrap();
    let before = dump(&mut volume);
    assert_eq!(
        volume.rename(
            (root, name("one")),
            (root, name("two")),
            Replace::Allowed,
            T1,
        ),
        Ok(())
    );
    assert_eq!(dump(&mut volume), before);
    assert_eq!(
        volume.rename((root, name("one")), (root, name("two")), Replace::Never, T1),
        Err(Error::Exists)
    );
    assert_eq!(dump(&mut volume), before);
    // The backend's legacy exact self-name no-op stays unchanged.
    assert_eq!(
        volume.rename((root, name("one")), (root, name("one")), Replace::Never, T1),
        Ok(())
    );
    assert_eq!(dump(&mut volume), before);
    assert_eq!(find(&mut volume, root, "one"), Ok(file));
    assert_eq!(find(&mut volume, root, "two"), Ok(file));
    assert_eq!(volume.attributes(file).unwrap().links, 2);
    assert_eq!(get(&mut volume, file), b"ordinary");
}

#[test]
fn rename_replaces_only_a_compatible_target_and_never_makes_a_directory_its_own_descendant() {
    let mut volume = fresh(256);
    let root = volume.root();
    let a = make(&mut volume, root, "a", Create::Directory);
    let b = make(&mut volume, a, "b", Create::Directory);
    let full = make(&mut volume, root, "full", Create::Directory);
    put(&mut volume, full, "x", b"x");
    let empty = make(&mut volume, root, "empty", Create::Directory);
    let one = put(&mut volume, root, "one", b"one");
    let two = put(&mut volume, root, "two", b"two");

    let mv = |volume: &mut Volume<RamDevice>, from: (NodeId, &str), to: (NodeId, &str), how| {
        volume.rename((from.0, name(from.1)), (to.0, name(to.1)), how, T1)
    };
    assert_eq!(
        mv(&mut volume, (root, "a"), (b, "inside"), Replace::Allowed),
        Err(Error::InvalidArgument)
    );
    assert_eq!(
        mv(&mut volume, (root, "a"), (a, "self"), Replace::Allowed),
        Err(Error::InvalidArgument)
    );
    assert_eq!(
        mv(&mut volume, (root, "one"), (root, "two"), Replace::Never),
        Err(Error::Exists)
    );
    assert_eq!(
        mv(
            &mut volume,
            (root, "one"),
            (root, "empty"),
            Replace::Allowed
        ),
        Err(Error::IsDirectory)
    );
    assert_eq!(
        mv(&mut volume, (root, "a"), (root, "one"), Replace::Allowed),
        Err(Error::NotDirectory)
    );
    assert_eq!(
        mv(&mut volume, (root, "a"), (root, "full"), Replace::Allowed),
        Err(Error::NotEmpty)
    );
    assert_eq!(
        mv(
            &mut volume,
            (root, "missing"),
            (root, "z"),
            Replace::Allowed
        ),
        Err(Error::NotFound)
    );
    let unchanged = dump(&mut volume);

    assert_eq!(
        mv(&mut volume, (root, "one"), (root, "one"), Replace::Never),
        Ok(())
    );
    assert_eq!(dump(&mut volume), unchanged);
    assert_eq!(
        mv(&mut volume, (root, "one"), (root, "two"), Replace::Allowed),
        Ok(())
    );
    assert_eq!(find(&mut volume, root, "one"), Err(Error::NotFound));
    assert_eq!(find(&mut volume, root, "two"), Ok(one));
    assert_eq!(volume.attributes(two).err(), Some(Error::NotFound));
    assert_eq!(
        mv(&mut volume, (root, "a"), (root, "empty"), Replace::Allowed),
        Ok(())
    );
    assert_eq!(volume.attributes(empty).err(), Some(Error::NotFound));
    assert_eq!(
        mv(&mut volume, (a, "b"), (root, "b"), Replace::Never),
        Ok(())
    );
    // The moved directory's new place is what the descendant rule now follows.
    assert_eq!(
        mv(&mut volume, (root, "empty"), (b, "a"), Replace::Never),
        Ok(())
    );
    assert_eq!(
        mv(&mut volume, (root, "b"), (a, "loop"), Replace::Never),
        Err(Error::InvalidArgument)
    );
    assert_eq!(volume.parent(a), Ok(b));
    assert_eq!(volume.parent(b), Ok(root));
    assert_eq!(volume.parent(root), Ok(root));
    assert_eq!(volume.parent(one), Err(Error::NotDirectory));
    assert_eq!(
        volume.create(
            root,
            name("null"),
            Create::Device(DeviceNumber {
                block: false,
                major: 1,
                minor: 3
            }),
            &Security::default(),
            T1
        ),
        Err(Error::NotSupported)
    );
    assert_eq!(volume.snapshot(one), Err(Error::NotSupported));
    assert_eq!(
        volume.map(one, Stream::Data, 0, 1, false, &mut |_| Ok(())),
        Err(Error::NotSupported)
    );
    assert_consistent(&volume);
    let after = dump(&mut volume);
    let mut volume = remount(volume);
    assert_eq!(dump(&mut volume), after);
}

#[test]
fn a_removed_file_stays_readable_while_retained_and_is_gone_after_release_or_remount() {
    let mut volume = fresh(256);
    let root = volume.root();
    let data = pattern(5, 2 * PAGE);
    let held = put(&mut volume, root, "held", &data);
    let other = put(&mut volume, root, "other", &data);
    volume.retain(held).unwrap();
    volume.retain(other).unwrap();
    volume.remove(root, name("held"), T1).unwrap();
    volume.remove(root, name("other"), T1).unwrap();
    assert_eq!(find(&mut volume, root, "held"), Err(Error::NotFound));
    assert_eq!(get(&mut volume, held), data);
    assert_eq!(volume.attributes(held).unwrap().links, 0);
    assert_eq!(
        volume.link(held, root, name("back"), T1),
        Err(Error::InvalidArgument)
    );

    volume.release(other).unwrap();
    assert_eq!(volume.attributes(other).err(), Some(Error::NotFound));
    assert_eq!(volume.release(other), Err(Error::InvalidArgument));

    // The holder disappears with the mount; the next mount reclaims the node.
    let free_before = volume.info().free_bytes;
    let mut volume = remount(volume);
    assert_eq!(volume.attributes(held).err(), Some(Error::NotFound));
    assert!(dump(&mut volume).is_empty());
    volume.sync().unwrap();
    assert_eq!(volume.info().free_bytes, free_before + 2 * PAGE as u64);
    assert_consistent(&volume);
}

#[test]
fn a_write_that_cannot_be_stored_whole_changes_nothing_and_space_returns_after_sync() {
    let mut volume = fresh(96);
    let root = volume.root();
    let data_pages = (volume.info().total_bytes / PAGE as u64) as usize;
    let file = put(
        &mut volume,
        root,
        "fill",
        &pattern(1, (data_pages - 2) * PAGE),
    );
    volume.sync().unwrap();
    let before = dump(&mut volume);
    assert_eq!(
        volume.write(file, Stream::Data, 0, &pattern(2, 3 * PAGE), T1),
        Err(Error::NoSpace)
    );
    let other = make(&mut volume, root, "other", Create::File);
    assert_eq!(
        volume.write(other, Stream::Data, 0, &pattern(2, 3 * PAGE), T1),
        Err(Error::NoSpace)
    );
    volume.remove(root, name("other"), T1).unwrap();
    assert_eq!(dump(&mut volume), before);

    // Pages of a committed file are reusable only once its removal is committed.
    volume.remove(root, name("fill"), T1).unwrap();
    assert_eq!(volume.info().free_bytes, 2 * PAGE as u64);
    volume.sync().unwrap();
    assert_eq!(volume.info().free_bytes, volume.info().total_bytes);
    put(&mut volume, root, "again", &pattern(3, data_pages * PAGE));
    assert_eq!(volume.info().free_bytes, 0);
    assert_consistent(&volume);
}

#[test]
fn many_small_transactions_roll_the_journal_into_alternating_checkpoints() {
    let mut volume = fresh(160);
    let root = volume.root();
    let journal = volume.geometry().journal_pages;
    let mut generations = Vec::new();
    for round in 0..(3 * journal + 5) {
        let label = format!("f{}", round % 7);
        match find(&mut volume, root, &label) {
            Ok(node) => volume
                .write(
                    node,
                    Stream::Data,
                    (round as u64 * 37) % 9000,
                    &pattern(round as u8, 700),
                    T1,
                )
                .unwrap(),
            Err(_) => {
                put(&mut volume, root, &label, &pattern(round as u8, 100));
            }
        }
        volume.sync().unwrap();
        if generations.last() != Some(&(volume.generation, volume.second_active)) {
            generations.push((volume.generation, volume.second_active));
        }
        assert_consistent(&volume);
    }
    assert!(generations.len() >= 4, "{generations:?}");
    assert!(
        generations
            .windows(2)
            .all(|pair| pair[1].0 == pair[0].0 + 1 && pair[1].1 != pair[0].1)
    );
    let expected = dump(&mut volume);
    let mut volume = Volume::mount(volume.into_device()).unwrap();
    assert_eq!(dump(&mut volume), expected);
    assert_eq!(volume.generation, generations.last().unwrap().0);
}

#[test]
fn a_tree_too_long_for_a_checkpoint_is_refused_when_it_would_grow() {
    let mut volume = fresh(96);
    let root = volume.root();
    let capacity = volume.geometry().checkpoint_capacity();
    let long = "n".repeat(200);
    let mut made = 0;
    let refused = loop {
        match volume.create(
            root,
            name(&format!("{long}{made}")),
            Create::File,
            &Security::default(),
            T0,
        ) {
            Ok(_) => made += 1,
            Err(error) => break error,
        }
    };
    assert_eq!(refused, Error::NoSpace);
    assert!(made > 50 && volume.state.bytes <= capacity);
    // What was accepted can always be committed, by either path.
    volume.sync().unwrap();
    volume.checkpoint().unwrap();
    let expected = dump(&mut volume);
    let mut volume = Volume::mount(volume.into_device()).unwrap();
    assert_eq!(dump(&mut volume), expected);
    volume.remove(root, name(&format!("{long}0")), T1).unwrap();
    make(&mut volume, root, "short", Create::File);
}

#[test]
fn a_device_without_a_volume_or_with_one_damaged_superblock_is_told_apart() {
    assert_eq!(
        Volume::mount(RamDevice::new(256)).err(),
        Some(Error::Corrupt)
    );
    assert_eq!(
        Volume::format(RamDevice::new(40), ID, T0).err(),
        Some(Error::NoSpace)
    );

    let mut volume = fresh(256);
    let root = volume.root();
    put(&mut volume, root, "f", b"data");
    volume.sync().unwrap();
    let expected = dump(&mut volume);
    let mut device = volume.into_device();
    device.0[0][20] ^= 1;
    let mut volume = Volume::mount(device).unwrap();
    assert_eq!(dump(&mut volume), expected);
    let mut device = volume.into_device();
    device.0[1][20] ^= 1;
    assert_eq!(Volume::mount(device).err(), Some(Error::Corrupt));
}

#[test]
fn a_device_error_stops_every_later_change_until_the_next_mount() {
    let mut volume = Volume::format(Lossy::new(160), ID, T0).unwrap();
    let root = volume.root();
    let file = put(&mut volume, root, "f", b"committed");
    volume.sync().unwrap();
    volume.device.budget = Some(0);
    assert_eq!(
        volume.write(file, Stream::Data, 0, b"x", T1),
        Err(Error::Io)
    );
    volume.device.budget = None;
    assert_eq!(volume.sync(), Err(Error::Io));
    assert_eq!(
        volume.create(root, name("g"), Create::File, &Security::default(), T1),
        Err(Error::Io)
    );
    let mut volume = Volume::mount(RamDevice(volume.into_device().durable)).unwrap();
    assert_eq!(get(&mut volume, file), b"committed");
}

struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
    fn below(&mut self, limit: u64) -> u64 {
        self.next() % limit
    }
}

#[test]
fn random_operations_match_a_plain_model_across_syncs_and_remounts() {
    use std::collections::BTreeMap as Model;
    for seed in 1..=6u64 {
        let mut rng = Rng(seed.wrapping_mul(0x9e37_79b9_7f4a_7c15));
        let mut volume = fresh(400);
        let mut model: Model<String, Vec<u8>> = Model::new();
        let mut committed = model.clone();
        let names: Vec<String> = (0..9).map(|i| format!("file{i}")).collect();
        for step in 0..600 {
            let root = volume.root();
            let label = &names[rng.below(names.len() as u64) as usize];
            let node = find(&mut volume, root, label).ok();
            assert_eq!(node.is_some(), model.contains_key(label));
            match rng.below(10) {
                0..=4 => {
                    let node = node.unwrap_or_else(|| make(&mut volume, root, label, Create::File));
                    let offset = rng.below(6 * PAGE as u64) as usize;
                    let data = pattern(step as u8, rng.below(3 * PAGE as u64) as usize + 1);
                    let content = model.entry(label.clone()).or_default();
                    match volume.write(node, Stream::Data, offset as u64, &data, T1) {
                        Ok(()) => {
                            if content.len() < offset + data.len() {
                                content.resize(offset + data.len(), 0);
                            }
                            content[offset..offset + data.len()].copy_from_slice(&data);
                        }
                        Err(error) => assert_eq!(error, Error::NoSpace),
                    }
                }
                5 => {
                    if let Some(node) = node {
                        let length = rng.below(7 * PAGE as u64);
                        match volume.resize(node, Stream::Data, length, T1) {
                            Ok(()) => model.get_mut(label).unwrap().resize(length as usize, 0),
                            Err(error) => assert_eq!(error, Error::NoSpace),
                        }
                    }
                }
                6 => {
                    if node.is_some() {
                        volume.remove(root, name(label), T1).unwrap();
                        model.remove(label);
                    }
                }
                7 => {
                    let other = &names[rng.below(names.len() as u64) as usize];
                    if node.is_some() {
                        volume
                            .rename(
                                (root, name(label)),
                                (root, name(other)),
                                Replace::Allowed,
                                T1,
                            )
                            .unwrap();
                        if other != label {
                            let content = model.remove(label).unwrap();
                            model.insert(other.clone(), content);
                        }
                    }
                }
                8 => {
                    volume.sync().unwrap();
                    committed = model.clone();
                }
                _ => {
                    // Losing power without a sync returns to the committed tree.
                    volume = Volume::mount(volume.into_device()).unwrap();
                    model = committed.clone();
                }
            }
            if step % 50 == 0 {
                assert_consistent(&volume);
            }
        }
        let root = volume.root();
        for (label, content) in &model {
            let node = find(&mut volume, root, label).unwrap();
            assert_eq!(&get(&mut volume, node), content, "seed {seed} {label}");
        }
        assert_eq!(dump(&mut volume).len(), model.len());
        assert_consistent(&volume);
    }
}

/// A device that loses power: after `budget` further writes or flushes every
/// effect fails. Writes since the last flush may each be kept or lost.
struct Lossy {
    durable: Vec<Page>,
    unflushed: Vec<(u32, Page)>,
    budget: Option<usize>,
    effects: usize,
}

impl Lossy {
    fn new(pages: u32) -> Self {
        Self {
            durable: vec![[0; PAGE]; pages as usize],
            unflushed: Vec::new(),
            budget: None,
            effects: 0,
        }
    }

    fn effect(&mut self) -> Result<()> {
        match &mut self.budget {
            Some(0) => return Err(Error::Io),
            Some(left) => *left -= 1,
            None => {}
        }
        self.effects += 1;
        Ok(())
    }

    /// Disk contents that this loss of power may leave behind.
    fn images(&self, rng: &mut Rng) -> Vec<Vec<Page>> {
        let mut images = Vec::new();
        let with = |keep: &dyn Fn(usize) -> bool| {
            let mut image = self.durable.clone();
            for (index, (page, bytes)) in self.unflushed.iter().enumerate() {
                if keep(index) {
                    image[*page as usize] = *bytes;
                }
            }
            image
        };
        images.push(with(&|_| false));
        images.push(with(&|_| true));
        for prefix in 1..self.unflushed.len() {
            images.push(with(&|index| index < prefix));
            // Everything but one earlier write: a later write can land first.
            images.push(with(&|index| index != prefix - 1));
        }
        for _ in 0..4 {
            let mask = rng.next();
            images.push(with(&|index| mask >> (index % 64) & 1 != 0));
        }
        if let Some((page, _)) = self.unflushed.last() {
            // The interrupted write left neither the old nor the new page.
            let mut torn = with(&|_| true);
            for (at, byte) in torn[*page as usize].iter_mut().enumerate() {
                *byte ^= (at as u8).wrapping_mul(31) | 1;
            }
            images.push(torn);
        }
        images
    }
}

impl PageDevice for Lossy {
    fn pages(&self) -> u32 {
        self.durable.len() as u32
    }
    fn read(&mut self, page: u32, output: &mut Page) -> Result<()> {
        *output = self
            .unflushed
            .iter()
            .rev()
            .find(|(at, _)| *at == page)
            .map(|(_, bytes)| *bytes)
            .unwrap_or(self.durable[page as usize]);
        Ok(())
    }
    fn write(&mut self, page: u32, input: &Page) -> Result<()> {
        self.effect()?;
        self.unflushed.push((page, *input));
        Ok(())
    }
    fn flush(&mut self) -> Result<()> {
        self.effect()?;
        for (page, bytes) in self.unflushed.drain(..) {
            self.durable[page as usize] = bytes;
        }
        Ok(())
    }
}

/// Runs until the device fails. `committed` is the tree of the last sync that
/// returned success; `attempt` is the tree a sync was storing when it failed.
fn workload(
    volume: &mut Volume<Lossy>,
    committed: &mut Vec<String>,
    attempt: &mut Option<Vec<String>>,
) -> Result<()> {
    let mut sync = |volume: &mut Volume<Lossy>| -> Result<()> {
        *attempt = Some(dump(volume));
        volume.sync()?;
        *committed = attempt.take().unwrap();
        Ok(())
    };
    let root = volume.root();
    let security = Security::default();
    let dir = volume.create(root, name("dir"), Create::Directory, &security, T0)?;
    let file = volume.create(dir, name("file"), Create::File, &security, T0)?;
    volume.write(file, Stream::Data, 0, &pattern(1, 3 * PAGE + 50), T0)?;
    sync(volume)?;
    volume.write(file, Stream::Data, PAGE as u64 - 10, &pattern(2, 600), T1)?;
    volume.write(
        file,
        Stream::Data,
        3 * PAGE as u64 + 50,
        &pattern(3, 2 * PAGE),
        T1,
    )?;
    sync(volume)?;
    let draft = volume.create(dir, name("file.tmp"), Create::File, &security, T1)?;
    volume.write(draft, Stream::Data, 0, &pattern(4, PAGE + 1), T1)?;
    sync(volume)?;
    // The usual safe replacement of a file: write a draft, sync, rename over.
    volume.rename(
        (dir, name("file.tmp")),
        (dir, name("file")),
        Replace::Allowed,
        T1,
    )?;
    sync(volume)?;
    volume.resize(draft, Stream::Data, 77, T1)?;
    volume.link(draft, root, name("alias"), T1)?;
    volume.create(
        root,
        name("link"),
        Create::Link(LinkKind::Symbolic, b"dir/file"),
        &security,
        T1,
    )?;
    sync(volume)?;
    volume.remove(dir, name("file"), T1)?;
    volume.rename(
        (root, name("dir")),
        (root, name("moved")),
        Replace::Never,
        T1,
    )?;
    sync(volume)?;
    // Enough transactions to pass through two checkpoints.
    for round in 0..(2 * volume.geometry().journal_pages + 3) {
        let label = format!("r{}", round % 5);
        let node = match volume.lookup(dir, name(&label), Match::Exact) {
            Ok(node) => node,
            Err(_) => volume.create(dir, name(&label), Create::File, &security, T1)?,
        };
        volume.write(
            node,
            Stream::Data,
            (round as u64 * 911) % 6000,
            &pattern(round as u8, 300),
            T1,
        )?;
        if round % 6 == 5 {
            volume.remove(dir, name(&label), T1)?;
        }
        sync(volume)?;
    }
    Ok(())
}

#[test]
fn losing_power_at_any_point_leaves_the_last_synced_tree_or_the_one_being_synced() {
    let formatted = Volume::format(Lossy::new(160), ID, T0)
        .unwrap()
        .into_device();
    assert!(formatted.unflushed.is_empty());
    let start = formatted.durable;

    let run = |budget: Option<usize>| {
        let mut device = Lossy::new(160);
        device.durable = start.clone();
        device.budget = budget;
        let mut volume = Volume::mount(device).unwrap();
        let mut committed = dump(&mut volume);
        let mut attempt = None;
        let result = workload(&mut volume, &mut committed, &mut attempt);
        (volume.into_device(), committed, attempt, result)
    };

    let (complete, final_tree, _, result) = run(None);
    assert_eq!(result, Ok(()));
    let effects = complete.effects;
    assert!(effects > 100, "{effects}");
    assert!(final_tree.len() >= 5);

    let mut rng = Rng(0x1234_5678_9abc_def1);
    let mut recovered_to_attempt = 0;
    let mut recovered_to_committed = 0;
    for budget in 0..effects {
        let (device, committed, attempt, result) = run(Some(budget));
        assert_eq!(result, Err(Error::Io), "budget {budget}");
        for (variant, image) in device.images(&mut rng).into_iter().enumerate() {
            let mut volume = Volume::mount(RamDevice(image))
                .unwrap_or_else(|error| panic!("budget {budget} image {variant}: {error:?}"));
            let tree = dump(&mut volume);
            if Some(&tree) == attempt.as_ref() && tree != committed {
                recovered_to_attempt += 1;
            } else {
                assert_eq!(tree, committed, "budget {budget} image {variant}");
                recovered_to_committed += 1;
            }
            assert_consistent(&volume);
            // The recovered volume accepts and keeps further work.
            if variant < 2 {
                let root = volume.root();
                put(&mut volume, root, "after", b"recovered");
                let expected = dump(&mut volume);
                let mut volume = remount(volume);
                assert_eq!(dump(&mut volume), expected);
            }
        }
    }
    assert!(recovered_to_attempt > 10, "{recovered_to_attempt}");
    assert!(recovered_to_committed > 100, "{recovered_to_committed}");
}

#[test]
fn a_mount_table_routes_prefixes_to_backends_and_marks_read_only_ones() {
    use crate::mount::MountTable;
    use alloc::boxed::Box;

    struct Frozen(Volume<RamDevice>);
    impl Backend for Frozen {
        fn info(&self) -> BackendInfo {
            let mut info = self.0.info();
            info.caps = info.caps.union(BackendCaps::READ_ONLY);
            info
        }
        fn root(&self) -> NodeId {
            self.0.root()
        }
        fn lookup(&mut self, directory: NodeId, name: Name<'_>, how: Match) -> Result<NodeId> {
            self.0.lookup(directory, name, how)
        }
        fn parent(&mut self, directory: NodeId) -> Result<NodeId> {
            self.0.parent(directory)
        }
        fn attributes(&mut self, node: NodeId) -> Result<Attributes> {
            self.0.attributes(node)
        }
        fn set_attributes(&mut self, _: NodeId, _: &AttributeChange, _: Timestamp) -> Result<()> {
            Err(Error::ReadOnly)
        }
        fn create(
            &mut self,
            _: NodeId,
            _: Name<'_>,
            _: Create<'_>,
            _: &Security,
            _: Timestamp,
        ) -> Result<NodeId> {
            Err(Error::ReadOnly)
        }
        fn link(&mut self, _: NodeId, _: NodeId, _: Name<'_>, _: Timestamp) -> Result<()> {
            Err(Error::ReadOnly)
        }
        fn remove(&mut self, _: NodeId, _: Name<'_>, _: Timestamp) -> Result<()> {
            Err(Error::ReadOnly)
        }
        fn rename(
            &mut self,
            _: (NodeId, Name<'_>),
            _: (NodeId, Name<'_>),
            _: Replace,
            _: Timestamp,
        ) -> Result<()> {
            Err(Error::ReadOnly)
        }
        fn read_directory(
            &mut self,
            directory: NodeId,
            entry: &mut dyn FnMut(DirEntry<'_>) -> Result<()>,
        ) -> Result<()> {
            self.0.read_directory(directory, entry)
        }
        fn link_target(&mut self, node: NodeId, target: &mut Vec<u8>) -> Result<LinkKind> {
            self.0.link_target(node, target)
        }
        fn read(
            &mut self,
            node: NodeId,
            stream: Stream<'_>,
            offset: u64,
            output: &mut [u8],
        ) -> Result<usize> {
            self.0.read(node, stream, offset, output)
        }
        fn write(
            &mut self,
            _: NodeId,
            _: Stream<'_>,
            _: u64,
            _: &[u8],
            _: Timestamp,
        ) -> Result<()> {
            Err(Error::ReadOnly)
        }
        fn resize(&mut self, _: NodeId, _: Stream<'_>, _: u64, _: Timestamp) -> Result<()> {
            Err(Error::ReadOnly)
        }
        fn sync(&mut self) -> Result<()> {
            Ok(())
        }
        fn retain(&mut self, node: NodeId) -> Result<()> {
            self.0.retain(node)
        }
        fn release(&mut self, node: NodeId) -> Result<()> {
            self.0.release(node)
        }
    }

    let mut catalog = fresh(128);
    let root = catalog.root();
    put(&mut catalog, root, "readme", b"catalog");
    let mut table = MountTable::new();
    table.mount("/home", 1, Box::new(fresh(128))).unwrap();
    table
        .mount("/mnt/mcp", 2, Box::new(Frozen(catalog)))
        .unwrap();
    assert_eq!(
        table.mount("/home", 3, Box::new(fresh(128))).err(),
        Some(Error::Exists)
    );
    assert_eq!(
        table.mount("/other", 1, Box::new(fresh(128))).err(),
        Some(Error::Exists)
    );
    assert_eq!(
        table.mount("relative", 4, Box::new(fresh(128))).err(),
        Some(Error::InvalidArgument)
    );

    let routes = table.routes();
    let home = routes.select("/home/dawn/.profile").unwrap();
    assert_eq!(
        (home.route.mount(), home.relative, home.route.read_only()),
        (1, "dawn/.profile", false)
    );
    let mcp = routes.select("/mnt/mcp/readme").unwrap();
    assert_eq!(
        (mcp.route.mount(), mcp.relative, mcp.route.read_only()),
        (2, "readme", true)
    );
    assert!(routes.select("/tmp/x").is_none());

    assert!(table.info(2).unwrap().caps.contains(BackendCaps::READ_ONLY));
    assert!(!table.info(1).unwrap().caps.contains(BackendCaps::READ_ONLY));
    assert!(table.info(9).is_none());
    let backend = table.backend(2).unwrap();
    let node = backend
        .lookup(backend.root(), name("readme"), Match::Exact)
        .unwrap();
    let mut bytes = [0; 16];
    assert_eq!(backend.read(node, Stream::Data, 0, &mut bytes), Ok(7));
    assert_eq!(
        backend.write(node, Stream::Data, 0, b"x", T1),
        Err(Error::ReadOnly)
    );
    let mut out = Vec::new();
    assert_eq!(
        backend.control(node, 0x71, &[], &mut out),
        Err(Error::NotSupported)
    );
    assert!(table.backend(9).is_none());
}
