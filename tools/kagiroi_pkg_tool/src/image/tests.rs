use super::*;
use crate::error::error_code;
use crate::store::TRUSTED_KEYS;
use kagiroi_pkg_format::{Arch, PreviousGeneration};
use std::fs;

#[test]
fn image_verification_checks_history_even_for_inactive_generations() {
    let work = tempfile::tempdir().unwrap();
    let root = work.path().join("store");
    Store::init(&root, Arch::Aarch64, &[], &[]).unwrap();
    let store = Store::open(&root).unwrap();

    // Build the image below the collection layer so this also covers images
    // written by older tools. Every object and the index have correct digests.
    let system_id = store.current(Profile::System).unwrap().1;
    for (case, previous) in [
        (
            "missing",
            PreviousGeneration {
                number: 2,
                id: system_id,
            },
        ),
        (
            "wrong-profile",
            PreviousGeneration {
                number: 1,
                id: system_id,
            },
        ),
    ] {
        let mut entries = collect(&store).unwrap();
        let extra = Generation::new(Profile::User, 3, Some(previous), vec![]).unwrap();
        let id = add_bytes(&mut entries, extra.to_canonical().into_bytes());
        entries.generations.push(GenerationRef {
            profile: extra.profile,
            number: extra.number,
            id,
        });
        let path = work.path().join(case);
        write_new_image(&store, &entries, File::create(&path).unwrap(), 0).unwrap();
        let at = ImageAt::file(&path);
        let before = fs::read(&path).unwrap();
        let rejected = |result: Result<Value>| {
            let error = result.unwrap_err();
            assert_eq!(error_code(&error), Some("PKG_GENERATION_CHAIN"), "{case}");
            assert_eq!(fs::read(&path).unwrap(), before);
        };
        rejected(verify_image(&at, TRUSTED_KEYS));
        rejected(switch_image(&at, Profile::User, 3));
        rejected(update_image(&store, &at));
        rejected(stage_image(&store, &at));
    }
}

fn add_bytes(entries: &mut Collected, bytes: Vec<u8>) -> Sha256Digest {
    let id = Sha256Digest::of(&bytes);
    entries.order.push(id);
    entries.bytes.insert(id, bytes);
    id
}

#[test]
fn image_checks_entry_headers_and_digests_of_implicit_empty_files() {
    use kagiroi_pkg_format::TreeEntry;
    let work = tempfile::tempdir().unwrap();
    let root = work.path().join("store");
    Store::init(&root, Arch::Aarch64, &[], &[]).unwrap();
    let store = Store::open(&root).unwrap();
    for (size, expected) in [(3, "PKG_ENTRY_MAGIC"), (0, "PKG_DIGEST_MISMATCH")] {
        let mut entries = collect(&store).unwrap();
        let mut manifest = Manifest::parse_authoring(
            r#"format = "kagiroi-package-v1"
name = "example"
version = "1.0"
kind = "elf"
arch = "aarch64"
runtime = "linux"
apply = "next-launch"

[source]
type = "local-dev"

[[entry]]
path = "app"
command = "example"
"#,
        )
        .unwrap();
        let sha256 = if size == 0 {
            Sha256Digest::of(b"wrong empty digest")
        } else {
            add_bytes(&mut entries, b"abc".to_vec())
        };
        let tree = Tree::new(vec![TreeEntry {
            path: "app".into(),
            kind: TreeEntryKind::File {
                size,
                sha256,
                executable: true,
            },
        }])
        .unwrap();
        let tree = add_bytes(&mut entries, tree.encode());
        manifest.tree = Some(tree);
        let id = add_bytes(&mut entries, manifest.to_canonical().unwrap().into_bytes());
        entries.packages.push(PackageRef {
            id,
            tree,
            signature: None,
        });
        let path = work.path().join(expected);
        write_new_image(&store, &entries, File::create(&path).unwrap(), 0).unwrap();
        let error = verify_image(&ImageAt::file(&path), TRUSTED_KEYS).unwrap_err();
        assert_eq!(error_code(&error), Some(expected), "{error}");
    }
}

#[test]
fn sequence_exhaustion_is_reported_before_writing_any_bytes() {
    let work = tempfile::tempdir().unwrap();
    let root = work.path().join("store");
    Store::init(&root, Arch::Aarch64, &[], &[]).unwrap();
    let store = Store::open(&root).unwrap();
    let path = work.path().join("store.img");
    build_image(&store, &path).unwrap();
    let at = ImageAt::file(&path);
    let mut header = ImageReader::open(&at).unwrap().superblock;
    header.sequence = u64::MAX;
    write_slot(&at, 0, &header).unwrap();
    let original = fs::read(&path).unwrap();
    let rejected = |result: Result<Value>| {
        let error = result.unwrap_err();
        assert_eq!(error_code(&error), Some("PKG_IMAGE_FORMAT"));
        assert_eq!(fs::read(&path).unwrap(), original);
    };
    rejected(update_image(&store, &at));
    rejected(stage_image(&store, &at));
    rejected(switch_image(&at, Profile::User, 1));
}
