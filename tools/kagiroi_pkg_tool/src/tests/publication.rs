use super::*;

#[test]
fn publishing_a_directory_keeps_an_existing_empty_destination() {
    use std::os::unix::fs::MetadataExt;

    let fx = Fixture::new();
    let temp = fx.path("staged");
    let out = fx.path("out");
    fs::create_dir(&temp).unwrap();
    fs::write(temp.join("file"), b"mine").unwrap();
    fs::create_dir(&out).unwrap();
    let original = fs::metadata(&out).unwrap();
    assert_eq!(
        code(crate::fsx::publish_dir(&temp, &out)),
        "PKG_TOOL_OUTPUT_EXISTS"
    );
    assert_eq!(fs::metadata(&out).unwrap().ino(), original.ino());
    assert_eq!(fs::read_dir(&out).unwrap().count(), 0);
    assert_eq!(fs::read(temp.join("file")).unwrap(), b"mine");
}

#[test]
fn failed_pointer_replacement_does_not_leave_a_temporary_file() {
    let fx = Fixture::new();
    fs::create_dir(fx.path("current")).unwrap();
    assert!(crate::fsx::replace_file(&fx.root, "current", b"next").is_err());
    assert!(fx.path("current").is_dir());
    assert_eq!(fs::read_dir(&fx.root).unwrap().count(), 1);
}

#[test]
fn deduplication_requires_a_complete_matching_object() {
    let fx = Fixture::new();
    let objects = Objects::create(&fx.path("objects")).unwrap();
    let original = objects.put_bytes(b"hello").unwrap();
    assert_eq!(objects.put_bytes(b"hello").unwrap(), original);
    let path = objects.path(&original.1);
    make_writable(&path);
    fs::write(&path, b"HELLO").unwrap();
    assert_eq!(code(objects.put_bytes(b"hello")), "PKG_DIGEST_MISMATCH");
    assert_eq!(fs::read_dir(objects.dir()).unwrap().count(), 1);
    assert_eq!(fs::read(path).unwrap(), b"HELLO");
}

#[test]
fn building_an_image_does_not_sweep_its_own_destination() {
    let fx = Fixture::new();
    let path = fx.path("store");
    Store::init(&path, Arch::Aarch64, &[], &[]).unwrap();
    let store = Store::open(&path).unwrap();
    let out = path.join("tmp/output.img");
    let keep = path.join("tmp/other");
    fs::write(&keep, b"other").unwrap();
    crate::image::build_image(&store, &out).unwrap();
    assert!(out.is_file());
    assert_eq!(
        code(crate::image::build_image(&store, &out)),
        "PKG_TOOL_OUTPUT_EXISTS"
    );
    assert_eq!(fs::read(keep).unwrap(), b"other");
}

#[test]
fn pending_output_cleans_up_on_write_error_and_never_replaces_a_competing_file() {
    let fx = Fixture::new();
    let out = fx.path("output");
    let result = crate::fsx::write_output(&out, 0o600, |file, _| {
        file.write_all(b"unfinished")?;
        assert!(!out.exists());
        Err::<(), _>(std::io::Error::other("write failed").into())
    });
    assert_eq!(result.unwrap_err().to_string(), "write failed");
    assert_eq!(fs::read_dir(&fx.root).unwrap().count(), 0);
    let result = crate::fsx::write_output(&out, 0o600, |file, _| {
        file.write_all(b"mine")?;
        fs::write(&out, b"theirs")?;
        Ok(())
    });
    assert_eq!(code(result), "PKG_TOOL_OUTPUT_EXISTS");
    assert_eq!(fs::read(out).unwrap(), b"theirs");
    assert_eq!(fs::read_dir(&fx.root).unwrap().count(), 1);
}

fn package(fx: &Fixture, name: &str, data: &[u8]) -> PathBuf {
    fx.pack_fhs_tar(
        name,
        &fhs_manifest(name, "", ""),
        &[
            file_member("./usr/lib/first", b"first", 0o644),
            file_member("./usr/lib/second", data, 0o644),
        ],
        KeyChoice::Dev,
    )
    .unwrap()
}

#[test]
fn root_export_checks_the_bytes_it_archives_and_can_retry() {
    let fx = Fixture::new();
    let root = fx.path("store");
    let original = b"second";
    Store::init(&root, Arch::Aarch64, &[package(&fx, "base", original)], &[]).unwrap();
    let store = Store::open(&root).unwrap();
    let object = store.objects().path(&Sha256Digest::of(original));
    let dir = fx.path("exports");
    fs::create_dir(&dir).unwrap();
    let out = dir.join("root.tar");
    make_writable(&object);
    for damaged in [b"SECOND".as_slice(), b"sec", b"second-extra"] {
        fs::write(&object, damaged).unwrap();
        assert_eq!(code(export_root(&store, &out, &[])), "PKG_DIGEST_MISMATCH");
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 0);
    }
    fs::remove_file(&object).unwrap();
    assert_eq!(
        code(export_root(&store, &out, &[])),
        "PKG_TOOL_OBJECT_MISSING"
    );
    assert_eq!(fs::read_dir(&dir).unwrap().count(), 0);
    write(&object, original, 0o444);
    let report = export_root(&store, &out, &[]).unwrap();
    assert_eq!(read_root(&out)["usr/lib/second"].1, original);
    let (size, sha) = hash_file(&out).unwrap();
    assert_eq!(report["tar_bytes"], size);
    assert_eq!(report["tar_sha256"], sha.to_text());
    assert!(export_root(&store, &out, &[]).is_err());
    assert_eq!(hash_file(&out).unwrap(), (size, sha));
    assert_eq!(fs::read_dir(&dir).unwrap().count(), 1);
}

#[test]
fn failed_store_init_keeps_the_destination_reusable() {
    let fx = Fixture::new();
    let a = package(&fx, "liba", b"a");
    let b = package(&fx, "libb", b"b");
    for existing in [false, true] {
        let root = fx.path(if existing { "empty" } else { "nested/new" });
        if existing {
            fs::create_dir(&root).unwrap();
            fs::set_permissions(&root, fs::Permissions::from_mode(0o700)).unwrap();
        }
        let system = std::slice::from_ref(&a);
        assert_eq!(
            code(Store::init(
                &root,
                Arch::Aarch64,
                system,
                std::slice::from_ref(&b)
            )),
            "PKG_OVERLAY_CONFLICT"
        );
        assert_eq!(root.exists(), existing);
        if existing {
            assert_eq!(fs::read_dir(&root).unwrap().count(), 0);
        }
        let report = Store::init(&root, Arch::Aarch64, system, &[]).unwrap();
        assert_eq!(report["store"], root.display().to_string());
        if existing {
            assert_eq!(
                fs::metadata(&root).unwrap().permissions().mode() & 0o777,
                0o700
            );
        }
        assert_eq!(
            code(Store::init(&root, Arch::Aarch64, &[], &[])),
            "PKG_TOOL_OUTPUT_EXISTS"
        );
        let store = Store::open(&root).unwrap();
        assert_eq!(names(&store, Profile::System), ["liba 1.0"]);
        store.verify().unwrap();
    }
}

#[test]
fn corrupted_store_object_cannot_be_reused_or_exported_to_a_boot_image() {
    use crate::compose::{ComposeOptions, PrefixPlacement, compose_rootfs};
    use crate::image::build_image;

    let fx = Fixture::new();
    let root = fx.path("store");
    let source = package(&fx, "base", b"hello");
    Store::init(&root, Arch::Aarch64, std::slice::from_ref(&source), &[]).unwrap();
    let store = Store::open(&root).unwrap();
    let digest = Sha256Digest::of(b"hello");
    let object = store.objects().path(&digest);
    make_writable(&object);
    fs::write(&object, b"HELLO").unwrap();
    assert_eq!(code(store.objects().read(&digest)), "PKG_DIGEST_MISMATCH");
    assert_eq!(code(store.import(&source)), "PKG_DIGEST_MISMATCH");
    let image = fx.path("disk.img");
    assert_eq!(
        code(build_image(&store, &image)),
        "PKG_TOOL_CONTENT_CHANGED"
    );
    assert!(!image.exists());
    let base = fx.path("base");
    base_rootfs(&base);
    let options = ComposeOptions {
        base_dir: base,
        out_dir: fx.path("output"),
        max_bytes: 1 << 30,
        skip: vec![],
        prefix: PrefixPlacement::Rootfs,
        system_generation: None,
        user_generation: None,
        store_only: false,
        omit: vec![],
    };
    assert_eq!(
        code(compose_rootfs(&store, &options)),
        "PKG_TOOL_CONTENT_CHANGED"
    );
    assert!(!options.out_dir.exists());
    fs::write(&object, b"hello").unwrap();
    compose_rootfs(&store, &options).unwrap();
    assert!(options.out_dir.join("rootfs.cpio").is_file());
}
