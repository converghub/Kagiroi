//! 像を引く順番と書き手の決まりの試験。像は形式の符号化だけで手で組む（IOOS の `pkg_store` の
//! 試験から移した組み方）。
use crate::digest::Sha256Digest;
use crate::generation::{Generation, GenerationPackage, Profile};
use crate::image::{
    CurrentGeneration, GenerationRef, IMAGE_BLOCK_BYTES, ImageIndex, ObjectRef, PackageRef,
    Superblock,
};
use crate::image_read::{
    DISK_REGION_ALIGN, ImageReadError, ImageReader, ImageWrite, ReadAt, ReadLimits,
    check_index_update, check_index_update_streaming, check_slot_update, classify_write,
    desktop_disk_region, desktop_home_header_offset,
};
use crate::manifest::{Arch, Manifest};
use crate::tree::{Tree, TreeEntry, TreeEntryKind};
use sha2::{Digest as _, Sha256};
use std::string::ToString;
use std::vec;
use std::vec::Vec;

struct Mem(Vec<u8>);

impl ReadAt for Mem {
    fn read_exact_at(&mut self, offset: u64, out: &mut [u8]) -> Result<(), ImageReadError> {
        let start = usize::try_from(offset).map_err(|_| ImageReadError::Read)?;
        let end = start.checked_add(out.len()).ok_or(ImageReadError::Read)?;
        out.copy_from_slice(self.0.get(start..end).ok_or(ImageReadError::Read)?);
        Ok(())
    }

    fn len(&self) -> u64 {
        self.0.len() as u64
    }
}

const LIMITS: ReadLimits = ReadLimits {
    whole_bytes: 1 << 20,
    window_bytes: 4096,
};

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

[setup]
readonly = ["share/data"]

[[entry]]
path = "bin/tool"
command = "tool"
"#;

const BLOCK: usize = IMAGE_BLOCK_BYTES as usize;

struct Built {
    bytes: Vec<u8>,
    file_offset: u64,
    index_offset: u64,
    index: ImageIndex,
    superblock: Superblock,
}

/// `tool`（`bin/tool`、そこへのリンク `bin/alias`、読み取り専用の `share/data`）を user の世代 1 に、
/// 空の system の世代 1 を持つ像。
fn build(file: &[u8]) -> Built {
    let data = b"data";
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
                sha256: Sha256Digest::of(file),
                executable: true,
            },
        },
        TreeEntry {
            path: "share".to_string(),
            kind: TreeEntryKind::Directory,
        },
        TreeEntry {
            path: "share/data".to_string(),
            kind: TreeEntryKind::File {
                size: data.len() as u64,
                sha256: Sha256Digest::of(data),
                executable: false,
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
        &data[..],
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
    .unwrap();
    let index_bytes = index.encode();
    let index_offset = bytes.len() as u64;
    bytes.extend_from_slice(&index_bytes);
    bytes.resize(bytes.len().div_ceil(BLOCK) * BLOCK, 0);
    let superblock = Superblock {
        sequence: 1,
        used_blocks: (bytes.len() / BLOCK) as u64,
        index_offset,
        index_length: index_bytes.len() as u64,
        index_sha256: Sha256Digest::of(&index_bytes),
        arch: Arch::Aarch64,
        system: CurrentGeneration {
            number: 1,
            id: system.id(),
        },
        user: CurrentGeneration {
            number: 1,
            id: user.id(),
        },
    };
    bytes[..BLOCK].copy_from_slice(&superblock.encode().unwrap());
    Built {
        bytes,
        file_offset,
        index_offset,
        index,
        superblock,
    }
}

fn program(len: usize) -> Vec<u8> {
    let mut bytes = b"\x7fELF\x02\x01\x01".to_vec();
    bytes.extend((0..len.saturating_sub(7)).map(|i| (i * 31 % 251) as u8));
    bytes
}

#[test]
fn a_prefix_file_resolves_reads_back_in_windows_and_keeps_its_mode() {
    let file = program(3 * LIMITS.window_bytes + 17);
    let mut image = ImageReader::open(Mem(build(&file).bytes), LIMITS).unwrap();
    assert_eq!(image.slot(), 0);
    let found = image.resolve("/opt/kagiroi/pkg/tool/bin/tool").unwrap();
    assert_eq!(found.package, "tool");
    assert_eq!(found.profile, Profile::User);
    assert_eq!(found.generation, 1);
    assert_eq!(found.length, file.len() as u64);
    assert!(found.executable);
    assert_eq!(found.mode, 0o755);
    image.verify(&found).unwrap();
    let mut copy = Vec::new();
    let mut window = vec![0u8; 4 * LIMITS.window_bytes];
    loop {
        let n = image
            .read_window(&found, copy.len() as u64, &mut window)
            .unwrap();
        if n == 0 {
            break;
        }
        assert!(n <= LIMITS.window_bytes, "one window at a time");
        copy.extend_from_slice(&window[..n]);
    }
    assert_eq!(copy, file);
    assert_eq!(image.read_file(&found).unwrap(), file);
    // 読み取り専用の宣言は許可に出る。
    let data = image.resolve("/opt/kagiroi/pkg/tool/share/data").unwrap();
    assert_eq!(data.mode, 0o444);
    // パッケージの中のリンクはたどる。
    let alias = image.resolve("/opt/kagiroi/pkg/tool/bin/alias").unwrap();
    assert_eq!(alias.resolved, "bin/tool");
    // 丸ごとの上限を超えるファイルは丸ごと読まない。
    let mut small = ImageReader::open(
        Mem(build(&file).bytes),
        ReadLimits {
            whole_bytes: 4096,
            window_bytes: 4096,
        },
    )
    .unwrap();
    let found = small.resolve("/opt/kagiroi/pkg/tool/bin/tool").unwrap();
    assert!(matches!(
        small.read_file(&found),
        Err(ImageReadError::TooLarge { .. })
    ));
}

#[test]
fn damaged_files_indexes_and_short_images_are_refused() {
    let file = program(2 * LIMITS.window_bytes);
    let built = build(&file);
    let mut bytes = built.bytes.clone();
    bytes[built.file_offset as usize + LIMITS.window_bytes + 3] ^= 0x40;
    let mut image = ImageReader::open(Mem(bytes), LIMITS).unwrap();
    let found = image.resolve("/opt/kagiroi/pkg/tool/bin/tool").unwrap();
    assert_eq!(
        image.verify(&found),
        Err(ImageReadError::Digest {
            what: "ファイル"
        })
    );
    assert_eq!(
        image.read_file(&found),
        Err(ImageReadError::Digest {
            what: "ファイル"
        })
    );
    let mut bytes = built.bytes.clone();
    bytes[built.index_offset as usize + 20] ^= 1;
    assert!(matches!(
        ImageReader::open(Mem(bytes), LIMITS),
        Err(ImageReadError::Digest { what: "索引" })
    ));
    let mut bytes = built.bytes.clone();
    bytes.truncate(bytes.len() - BLOCK);
    assert!(matches!(
        ImageReader::open(Mem(bytes), LIMITS),
        Err(ImageReadError::Inconsistent { .. })
    ));
    let tiny = ReadLimits {
        whole_bytes: 10,
        window_bytes: 4096,
    };
    assert!(matches!(
        ImageReader::open(Mem(built.bytes), tiny),
        Err(ImageReadError::TooLarge { what: "索引", .. })
    ));
}

/// `/home` の範囲の見出し（`abi::storage::persistent_pages` の形）。
fn home_header(pages: u32) -> [u8; 512] {
    let mut header = [0u8; 512];
    header[..8].copy_from_slice(b"KGPV0001");
    header[8..12].copy_from_slice(&1u32.to_le_bytes());
    header[12..16].copy_from_slice(&pages.to_le_bytes());
    let check = Sha256::digest(&header[..40]);
    header[40..72].copy_from_slice(&check);
    header
}

#[test]
fn the_store_region_starts_after_the_home_extent_on_a_megabyte_boundary() {
    let first = desktop_home_header_offset();
    assert_eq!(first, 8 << 20);
    // 今のデスクトップのディスク: 8 MiB + 16,384 ページ = 72 MiB で、もう境目。
    let disk = 72u64 << 20;
    assert_eq!(
        desktop_disk_region(&home_header(16 * 1024), disk),
        Some(72 << 20)
    );
    // 境目でない終わりは切り上げる。
    assert_eq!(
        desktop_disk_region(&home_header(16 * 1024 + 1), 80 << 20),
        Some((72 << 20) + DISK_REGION_ALIGN)
    );
    // 見出しが無い・壊れている・ディスクより大きいと言う範囲は、置き場の範囲も無い。
    assert_eq!(desktop_disk_region(&[0u8; 512], disk), None);
    let mut bad = home_header(16 * 1024);
    bad[12] ^= 1;
    assert_eq!(desktop_disk_region(&bad, disk), None);
    assert_eq!(
        desktop_disk_region(&home_header(16 * 1024), disk - 512),
        None
    );
}

#[test]
fn the_writer_appends_and_rewrites_only_the_unused_slot() {
    let built = build(&program(100));
    let current = built.superblock;
    let used = current.used_blocks * IMAGE_BLOCK_BYTES;
    // 使っている範囲の後ろは書き足せる。
    assert_eq!(
        classify_write(0, &current, used, 4096).unwrap(),
        ImageWrite::Append
    );
    assert_eq!(
        classify_write(0, &current, used + 512, 512).unwrap(),
        ImageWrite::Append
    );
    // 使っている範囲（またぐものも）、今の枠、枠の一部は断る。
    for (offset, length) in [
        (2 * IMAGE_BLOCK_BYTES, 4096),
        (used - 512, 1024),
        (0, 4096),
        (4096, 512),
        (4096 + 512, 4096),
        (used, 0),
    ] {
        assert!(
            classify_write(0, &current, offset, length).is_err(),
            "{offset} {length}"
        );
    }
    assert_eq!(
        classify_write(0, &current, 4096, 4096).unwrap(),
        ImageWrite::Slot(1)
    );
    assert_eq!(
        classify_write(1, &current, 0, 4096).unwrap(),
        ImageWrite::Slot(0)
    );

    // 世代を切り替えるだけ（同じ索引、sequence を 1 進める）。
    let mut next = current;
    next.sequence = 2;
    let index_bytes = built.index.encode();
    let checked = check_slot_update(&current, &next.encode().unwrap()).unwrap();
    assert_eq!(checked, next);
    check_index_update(&built.index, &next, &index_bytes).unwrap();
    // sequence が飛ぶ、戻る、used_blocks が減る、arch が違う、は断る。
    let changes: [fn(&mut Superblock); 3] = [
        |s| s.sequence = 3,
        |s| s.sequence = 1,
        |s| s.arch = Arch::X86_64,
    ];
    for change in changes {
        let mut bad = next;
        change(&mut bad);
        assert!(check_slot_update(&current, &bad.encode().unwrap()).is_err());
    }
    assert!(check_slot_update(&current, &[0u8; 4096]).is_err());
    let mut shrink = current;
    shrink.sequence = 2;
    shrink.used_blocks -= 1;
    shrink.index_length = 40;
    shrink.index_offset = 2 * IMAGE_BLOCK_BYTES;
    assert!(check_slot_update(&current, &shrink.encode().unwrap()).is_err());

    // 書き足した索引: 前のものを全部同じまま持ち、新しい今の世代を持つこと。
    let mut grown = built.index.clone();
    let extra = ObjectRef {
        sha256: Sha256Digest::of(b"new generation"),
        offset: used,
        length: 14,
    };
    grown.objects.push(extra);
    grown.generations.push(GenerationRef {
        profile: Profile::User,
        number: 2,
        id: extra.sha256,
    });
    let grown = ImageIndex::new(grown.objects, grown.packages, grown.generations).unwrap();
    let grown_bytes = grown.encode();
    let mut appended = next;
    appended.used_blocks = current.used_blocks + 1 + grown_bytes.len().div_ceil(BLOCK) as u64;
    appended.index_offset = used + IMAGE_BLOCK_BYTES;
    appended.index_length = grown_bytes.len() as u64;
    appended.index_sha256 = Sha256Digest::of(&grown_bytes);
    appended.user = CurrentGeneration {
        number: 2,
        id: extra.sha256,
    };
    check_slot_update(&current, &appended.encode().unwrap()).unwrap();
    assert_eq!(
        check_index_update(&built.index, &appended, &grown_bytes).unwrap(),
        grown
    );
    // 索引の SHA-256 が違う。
    let mut wrong = grown_bytes.clone();
    wrong[45] ^= 1;
    assert!(check_index_update(&built.index, &appended, &wrong).is_err());
    // 前の世代を落とした索引。
    let dropped = ImageIndex::new(
        grown.objects.clone(),
        grown.packages.clone(),
        grown
            .generations
            .iter()
            .copied()
            .filter(|g| !(g.profile == Profile::User && g.number == 1))
            .collect(),
    )
    .unwrap();
    let dropped_bytes = dropped.encode();
    let mut dropping = appended;
    dropping.index_length = dropped_bytes.len() as u64;
    dropping.index_sha256 = Sha256Digest::of(&dropped_bytes);
    assert!(check_index_update(&built.index, &dropping, &dropped_bytes).is_err());
    // 今の世代が索引に無い。
    let mut missing = next;
    missing.user.number = 9;
    assert!(check_index_update(&built.index, &missing, &index_bytes).is_err());

    // 索引を丸ごと持たない確かめも同じ答え（StorageOS の書き手）。
    let place = |index_bytes: &[u8], superblock: &Superblock| {
        let mut bytes = built.bytes.clone();
        bytes.resize((superblock.used_blocks * IMAGE_BLOCK_BYTES) as usize, 0);
        let at = superblock.index_offset as usize;
        bytes[at..at + index_bytes.len()].copy_from_slice(index_bytes);
        Mem(bytes)
    };
    check_index_update_streaming(&mut place(&index_bytes, &next), &current, &next).unwrap();
    check_index_update_streaming(&mut place(&grown_bytes, &appended), &current, &appended).unwrap();
    assert!(
        check_index_update_streaming(&mut place(&wrong, &appended), &current, &appended).is_err()
    );
    assert!(
        check_index_update_streaming(&mut place(&dropped_bytes, &dropping), &current, &dropping)
            .is_err()
    );
    assert!(
        check_index_update_streaming(&mut place(&index_bytes, &missing), &current, &missing)
            .is_err()
    );
    // 新しく足した中身が、前の使っている範囲の中にある索引。
    let mut inside = built.index.clone();
    let sneaky = ObjectRef {
        sha256: Sha256Digest::of(b"sneaky"),
        offset: 2 * IMAGE_BLOCK_BYTES,
        length: 6,
    };
    inside.objects.push(sneaky);
    let inside = ImageIndex {
        objects: {
            let mut o = inside.objects;
            o.sort_by_key(|o| o.sha256.0);
            o
        },
        packages: inside.packages,
        generations: inside.generations,
        gates: inside.gates,
        rollbacks: inside.rollbacks,
    };
    let inside_bytes = inside.encode();
    let mut sneaking = appended;
    sneaking.user = current.user;
    sneaking.index_length = inside_bytes.len() as u64;
    sneaking.index_sha256 = Sha256Digest::of(&inside_bytes);
    assert!(
        check_index_update_streaming(&mut place(&inside_bytes, &sneaking), &current, &sneaking)
            .is_err()
    );
}

#[test]
fn a_newer_slot_whose_index_does_not_check_out_falls_back_to_the_previous_slot() {
    let built = build(&program(100));
    let mut bytes = built.bytes.clone();
    let mut newer = built.superblock;
    newer.sequence = 2;
    newer.index_sha256 = Sha256Digest::of(b"not the index");
    bytes[BLOCK..2 * BLOCK].copy_from_slice(&newer.encode().unwrap());
    let image = ImageReader::open(Mem(bytes.clone()), LIMITS).unwrap();
    assert_eq!(image.slot(), 0);
    assert_eq!(image.superblock().sequence, 1);
    // 前の枠も使えなければ、新しい方の誤り。
    bytes[..BLOCK].copy_from_slice(&[0u8; BLOCK]);
    assert!(matches!(
        ImageReader::open(Mem(bytes), LIMITS),
        Err(ImageReadError::Digest { what: "索引" })
    ));
}

/// `built` に user の世代 2（世代 1 を前として指す、同じパッケージ）を書き足し、今にした像
/// （`pkg add` で入れたあとの形）。返すのは像と、世代 1・2 の今の印。
fn with_second_generation(built: &Built) -> (Vec<u8>, CurrentGeneration, CurrentGeneration) {
    let current = built.superblock;
    let mut bytes = built.bytes.clone();
    let user1 = CurrentGeneration {
        number: 1,
        id: current.user.id,
    };
    let package = built.index.packages[0].id;
    let user2 = Generation::new(
        Profile::User,
        2,
        Some(crate::generation::PreviousGeneration {
            number: 1,
            id: user1.id,
        }),
        vec![GenerationPackage {
            name: "tool".to_string(),
            version: "1.0.0".to_string(),
            kind: crate::manifest::PackageKind::Elf,
            id: package,
        }],
    )
    .unwrap();
    let user2_bytes = user2.to_canonical().into_bytes();
    let offset = bytes.len() as u64;
    bytes.extend_from_slice(&user2_bytes);
    bytes.resize(bytes.len().div_ceil(BLOCK) * BLOCK, 0);
    let mut objects = built.index.objects.clone();
    objects.push(ObjectRef {
        sha256: user2.id(),
        offset,
        length: user2_bytes.len() as u64,
    });
    let mut generations = built.index.generations.clone();
    generations.push(GenerationRef {
        profile: Profile::User,
        number: 2,
        id: user2.id(),
    });
    let index = ImageIndex::new(objects, built.index.packages.clone(), generations).unwrap();
    let index_bytes = index.encode();
    let index_offset = bytes.len() as u64;
    bytes.extend_from_slice(&index_bytes);
    bytes.resize(bytes.len().div_ceil(BLOCK) * BLOCK, 0);
    let user2_current = CurrentGeneration {
        number: 2,
        id: user2.id(),
    };
    let next = Superblock {
        sequence: 2,
        used_blocks: (bytes.len() / BLOCK) as u64,
        index_offset,
        index_length: index_bytes.len() as u64,
        index_sha256: Sha256Digest::of(&index_bytes),
        user: user2_current,
        ..current
    };
    bytes[BLOCK..2 * BLOCK].copy_from_slice(&next.encode().unwrap());
    (bytes, user1, user2_current)
}

fn rollback_record(package: Sha256Digest, sequence: u64) -> crate::rollback::RollbackRecord {
    crate::rollback::RollbackRecord {
        profile: Profile::User,
        package,
        name: "tool".to_string(),
        version: "1.0.0".to_string(),
        back_to: "0.9.0".to_string(),
        from_generation: 2,
        to_generation: Some(1),
        reason: "no_health_within_20.0s".to_string(),
        by: "kagiroi-live-swap".to_string(),
        session: "ab12cd34".to_string(),
        seq: 7,
        at_unix_ms: Some(1_765_000_000_000),
        sequence,
    }
}

#[test]
fn rollback_integers_must_round_trip_through_toml() {
    let max = i64::MAX as u64;
    let mut record = rollback_record(Sha256Digest::of(b"pkg"), max);
    record.from_generation = max;
    record.to_generation = Some(max - 1);
    record.seq = max;
    record.at_unix_ms = Some(max);
    record.validate().unwrap();
    assert_eq!(
        crate::rollback::RollbackRecord::parse_canonical(record.to_canonical().as_bytes()).unwrap(),
        record
    );
    use crate::rollback::RollbackRecord;
    let too_large = max + 1;
    for invalid in [
        RollbackRecord {
            from_generation: too_large,
            ..record.clone()
        },
        RollbackRecord {
            to_generation: Some(too_large),
            ..record.clone()
        },
        RollbackRecord {
            seq: too_large,
            ..record.clone()
        },
        RollbackRecord {
            at_unix_ms: Some(too_large),
            ..record.clone()
        },
        RollbackRecord {
            sequence: too_large,
            ..record
        },
    ] {
        assert!(invalid.validate().is_err(), "{invalid:?}");
    }
}

#[test]
fn a_rollback_record_and_the_previous_generation_pass_the_writer_rules() {
    let built = build(&program(100));
    let (mut bytes, user1, user2) = with_second_generation(&built);
    let mut image = ImageReader::open(Mem(bytes.clone()), LIMITS).unwrap();
    assert_eq!(image.slot(), 1);
    assert_eq!(image.superblock().user, user2);
    let current = *image.superblock();
    let index = image.index().clone();
    let package = index.packages[0].id;
    let record = rollback_record(package, current.sequence + 1);
    // The record round-trips in its canonical form.
    let text = record.to_canonical();
    assert_eq!(
        crate::rollback::RollbackRecord::parse_canonical(text.as_bytes()).unwrap(),
        record
    );
    assert!(record.covers(&package, "other", "9"));
    assert!(record.covers(&Sha256Digest::of(b"rebuilt"), "tool", "1.0.0"));
    assert!(!record.covers(&Sha256Digest::of(b"rebuilt"), "tool", "1.0.1"));
    let plan = crate::rollback::plan(
        image.slot(),
        &current,
        &index,
        &record,
        Some(user1),
        current.used_blocks,
    )
    .unwrap();
    assert_eq!(plan.slot, 0);
    assert_eq!(plan.superblock.user, user1);
    assert_eq!(plan.superblock.system, current.system);
    // Each write is what StorageOS lets through: appends behind the used
    // range, then the unused slot, checked streaming like StorageOS does.
    for (offset, data) in &plan.appends {
        assert_eq!(
            classify_write(image.slot(), &current, *offset, data.len() as u64).unwrap(),
            ImageWrite::Append
        );
        let end = *offset as usize + data.len();
        if bytes.len() < end {
            bytes.resize(end, 0);
        }
        bytes[*offset as usize..end].copy_from_slice(data);
    }
    assert_eq!(
        classify_write(image.slot(), &current, 0, 4096).unwrap(),
        ImageWrite::Slot(0)
    );
    check_index_update_streaming(&mut Mem(bytes.clone()), &current, &plan.superblock).unwrap();
    bytes[..BLOCK].copy_from_slice(&plan.slot_bytes);
    image = ImageReader::open(Mem(bytes.clone()), LIMITS).unwrap();
    assert_eq!(image.slot(), 0);
    assert_eq!(image.superblock().user.number, 1);
    assert_eq!(image.superblock().sequence, 3);
    assert_eq!(
        image.index().version(),
        crate::image::INDEX_VERSION_WITH_ROLLBACKS
    );
    assert_eq!(image.rollbacks().unwrap(), vec![record.clone()]);
    // Generation 2 stays in the store: `pkg switch user 2` can go back to it.
    image.generation(Profile::User, 2).unwrap();

    // A later index that leaves the rollback row out (a writer that did not
    // carry it) is refused, by both checks.
    let after = *image.superblock();
    let dropped = ImageIndex::new(
        image.index().objects.clone(),
        image.index().packages.clone(),
        image.index().generations.clone(),
    )
    .unwrap();
    let dropped_bytes = dropped.encode();
    let at = bytes.len() as u64;
    bytes.extend_from_slice(&dropped_bytes);
    bytes.resize(bytes.len().div_ceil(BLOCK) * BLOCK, 0);
    let bad = Superblock {
        sequence: after.sequence + 1,
        used_blocks: (bytes.len() / BLOCK) as u64,
        index_offset: at,
        index_length: dropped_bytes.len() as u64,
        index_sha256: Sha256Digest::of(&dropped_bytes),
        ..after
    };
    assert!(check_index_update(image.index(), &bad, &dropped_bytes).is_err());
    assert!(check_index_update_streaming(&mut Mem(bytes.clone()), &after, &bad).is_err());

    // The plan refuses a record that is not for the next slot, an append
    // inside the used range and a reason with other characters.
    assert!(
        crate::rollback::plan(0, &after, image.index(), &record, None, after.used_blocks).is_err()
    );
    let next = rollback_record(package, after.sequence + 1);
    assert!(
        crate::rollback::plan(0, &after, image.index(), &next, None, after.used_blocks - 1)
            .is_err()
    );
    let mut spaced = next.clone();
    spaced.reason = "no health".to_string();
    assert!(
        crate::rollback::plan(0, &after, image.index(), &spaced, None, after.used_blocks).is_err()
    );
    // A second mark for the same package (no generation change) keeps the first.
    let mut again = next;
    again.to_generation = None;
    let plan =
        crate::rollback::plan(0, &after, image.index(), &again, None, after.used_blocks).unwrap();
    assert_eq!(plan.index.rollbacks.len(), 2);
    assert_eq!(plan.superblock.user, after.user);
}

#[test]
fn gate_records_ride_in_the_index_and_are_checked_with_their_signature() {
    use crate::gate::{GateAttestation, GateResult};
    use crate::image::GateRef;
    use crate::signature::{Signature, SignedKind};
    let built = build(&program(100));
    let package = built.index.packages[0].id;
    let gate = GateAttestation {
        package,
        name: "tool".to_string(),
        delivered: GateResult::Pass,
        host_check: GateResult::Pass,
        vm_compare: GateResult::Pass,
        compare_method: Some(crate::policy::VM_COMPARE_METHODS[0].to_string()),
        host_check_key: Some("package_id".to_string()),
        compare_key: Some("package_id".to_string()),
        purpose: Some(crate::gate::GatePurpose::Pass),
        expect: Some("3 乗".to_string()),
        records: vec!["gr-0123456789ab".to_string()],
        records_sha256: Sha256Digest::of(b"lines"),
    };
    let seed = [9u8; 32];
    let signature = Signature::sign(SignedKind::Gate, gate.id(), &seed);
    let key = signature.public_key;
    // 前の像の後ろに、要約・署名・版 2 の索引を書き足し、次の枠を作る。
    let mut bytes = built.bytes.clone();
    let mut objects = built.index.objects.clone();
    let mut put = |bytes: &mut Vec<u8>, data: &[u8]| {
        let offset = bytes.len() as u64;
        bytes.extend_from_slice(data);
        bytes.resize(bytes.len().div_ceil(BLOCK) * BLOCK, 0);
        objects.push(ObjectRef {
            sha256: Sha256Digest::of(data),
            offset,
            length: data.len() as u64,
        });
    };
    let gate_text = gate.to_canonical();
    let signature_text = signature.to_canonical();
    put(&mut bytes, gate_text.as_bytes());
    put(&mut bytes, signature_text.as_bytes());
    let index = ImageIndex::new(
        objects,
        built.index.packages.clone(),
        built.index.generations.clone(),
    )
    .unwrap()
    .with_gates(vec![GateRef {
        package,
        gate: gate.id(),
        signature: Sha256Digest::of(signature_text.as_bytes()),
    }])
    .unwrap();
    let index_bytes = index.encode();
    assert_eq!(&index_bytes[8..12], &2u32.to_le_bytes());
    assert_eq!(ImageIndex::decode(&index_bytes, 1 << 20).unwrap(), index);
    let index_offset = bytes.len() as u64;
    bytes.extend_from_slice(&index_bytes);
    bytes.resize(bytes.len().div_ceil(BLOCK) * BLOCK, 0);
    let mut next = built.superblock;
    next.sequence = 2;
    next.used_blocks = (bytes.len() / BLOCK) as u64;
    next.index_offset = index_offset;
    next.index_length = index_bytes.len() as u64;
    next.index_sha256 = Sha256Digest::of(&index_bytes);
    // 書き手の決まり: 版 1 から版 2 へ、前のものを全部残して足すのは通る。
    check_index_update(&built.index, &next, &index_bytes).unwrap();
    check_index_update_streaming(&mut Mem(bytes.clone()), &built.superblock, &next).unwrap();
    bytes[BLOCK..2 * BLOCK].copy_from_slice(&next.encode().unwrap());
    let mut image = ImageReader::open(Mem(bytes.clone()), LIMITS).unwrap();
    assert_eq!(image.slot(), 1);
    let record = image.gate_record(&package, &[key]).unwrap().unwrap();
    assert!(record.signature_ok && record.host_checks_passed && record.vm_compare_passed);
    assert_eq!(record.package, package);
    // 目的の結果と期待した見え方も、像から判定の入力に届く。
    assert_eq!(record.purpose, Some(crate::gate::GatePurpose::Pass));
    assert_eq!(record.expect.as_deref(), Some("3 乗"));
    // 知らない鍵の署名は通らない（判定は確認待ちになる）。
    let other = image
        .gate_record(&package, &[[1u8; kagiroi_pqc::PUBLIC_KEY_BYTES]])
        .unwrap()
        .unwrap();
    assert!(!other.signature_ok);
    // 関門の行の無いパッケージ。
    assert_eq!(
        image.gate_record(&Sha256Digest::of(b"x"), &[key]).unwrap(),
        None
    );
    // 版 2 から関門の行を落とす索引は、書き手の決まりで断る。
    let dropped = ImageIndex::new(
        index.objects.clone(),
        index.packages.clone(),
        index.generations.clone(),
    )
    .unwrap();
    let dropped_bytes = dropped.encode();
    let mut third = next;
    third.sequence = 3;
    third.index_length = dropped_bytes.len() as u64;
    third.index_sha256 = Sha256Digest::of(&dropped_bytes);
    assert!(check_index_update(&index, &third, &dropped_bytes).is_err());
}
