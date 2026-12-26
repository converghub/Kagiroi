//! 入力ごとには正しいパス・データが、合成後にも同じ意味で読めること。
use super::*;
use crate::compose::compose_rootfs;
use kagiroi_pkg_format::toml_subset;

const RECORD: &str = "opt/kagiroi/rootfs-file-digests-v1.txt";

#[test]
fn moving_a_prefix_package_to_the_store_disk_removes_only_its_old_copy() {
    let fx = Fixture::new();
    let store = init_store(&fx, &[], &[fx.pack_tool()]);
    let mut options = compose_options(&fx);
    compose_rootfs(&store, &options).unwrap();
    options.base_dir = options.out_dir;
    options.out_dir = fx.path("next");
    options.prefix = crate::compose::PrefixPlacement::StoreDisk;
    options.omit = vec!["opt/kagiroi/pkg/tool".into()];

    let report = compose_rootfs(&store, &options).unwrap();
    let archive = options.out_dir.join("rootfs.cpio");
    let entries = scan_base(&archive).unwrap();
    let get = |path: &str| entries.iter().find(|e| e.name == path).unwrap();
    assert!(
        !entries
            .iter()
            .any(|e| e.name.starts_with("opt/kagiroi/pkg/tool"))
    );
    assert_eq!(get("opt/kagiroi/pkg").mode & 0o170000, 0o040000);
    let command = get("usr/local/bin/tool");
    assert_eq!(command.mode & 0o170000, 0o120000);
    let target = "/opt/kagiroi/pkg/tool/bin/tool.kex";
    assert_eq!(
        read_base_data(&archive, command).unwrap(),
        target.as_bytes()
    );
    assert_eq!(report["commands"].as_array().unwrap().len(), 1);
    let placement = get("opt/kagiroi/pkg-store/placement.toml");
    let text = String::from_utf8(read_base_data(&archive, placement).unwrap()).unwrap();
    let document = toml_subset::parse(&text).unwrap();
    assert_eq!(
        document.array_table("command")[0].get("target"),
        Some(&toml_subset::Value::Str(target.into()))
    );
}

#[test]
fn a_store_command_needs_the_mount_directory() {
    let fx = Fixture::new();
    let store = init_store(&fx, &[], &[fx.pack_tool()]);
    let mut options = compose_options(&fx);
    options.prefix = crate::compose::PrefixPlacement::StoreDisk;
    options.omit = vec!["opt/kagiroi/pkg".into()];
    let err = compose_rootfs(&store, &options).unwrap_err();
    assert!(format!("{err:#}").contains("usr/local/bin/tool"));
    assert!(!options.out_dir.exists());
}

#[test]
fn a_package_link_cannot_point_to_an_omitted_file_in_store_disk_mode() {
    let fx = Fixture::new();
    let mut options = compose_options(&fx);
    options.prefix = crate::compose::PrefixPlacement::StoreDisk;
    options.omit = vec!["usr/lib/current.so".into()];
    let pkg = fx
        .pack_fhs_tar(
            "drivers",
            &fhs_manifest("drivers", "", ""),
            &[
                file_member("usr/lib/current.so", b"shared", 0o644),
                link_member("usr/lib/alias.so", "current.so"),
            ],
            KeyChoice::Dev,
        )
        .unwrap();
    let store = init_store(&fx, &[pkg], &[fx.pack_tool()]);
    let err = compose_rootfs(&store, &options).unwrap_err();
    assert!(format!("{err:#}").contains("usr/lib/alias.so"));
    assert!(!options.out_dir.exists());
}

#[test]
fn subsequent_composition_rejects_removing_the_only_copy_of_a_shared_library() {
    let fx = Fixture::new();
    let mut options = compose_options(&fx);
    let group = vec![42; 100_000];
    let pkg = fx
        .pack_fhs_tar(
            "drivers",
            &fhs_manifest("drivers", "", ""),
            &[
                file_member("usr/lib/a.so", &group, 0o644),
                file_member("usr/lib/b.so", &group, 0o644),
            ],
            KeyChoice::Dev,
        )
        .unwrap();
    let original = init_store(&fx, &[pkg], &[]);
    let report = compose_rootfs(&original, &options).unwrap();
    assert_eq!(report["deduplicated_as_links"]["files"], 1);
    let blank = fx.path("blank");
    Store::init(&blank, Arch::Aarch64, &[], &[]).unwrap();
    let next = Store::open(&blank).unwrap();
    options.base_dir = options.out_dir;
    options.out_dir = fx.path("second");
    options.omit = vec!["usr/lib/a.so".into()];
    let err = compose_rootfs(&next, &options).unwrap_err();
    assert!(format!("{err:#}").contains("usr/lib/b.so"));
    assert!(!options.out_dir.exists());
    options.omit.push("usr/lib/b.so".into());
    compose_rootfs(&next, &options).unwrap();
}

#[test]
fn the_digest_record_is_a_single_reserved_regular_file() {
    for path in [RECORD, "opt/kagiroi/rootfs-file-digests-v1.txt/extra"] {
        let fx = Fixture::new();
        let options = compose_options(&fx);
        let pkg = fx
            .pack_fhs_tar(
                "clash",
                &fhs_manifest("clash", "", ""),
                &[file_member(path, b"not the digest record", 0o644)],
                KeyChoice::Dev,
            )
            .unwrap();
        let store = init_store(&fx, &[pkg], &[]);
        let err = compose_rootfs(&store, &options).unwrap_err();
        assert_eq!(error_code(&err), Some("PKG_OVERLAY_CONFLICT"));
        assert!(!options.out_dir.exists());
    }
}

#[test]
fn input_cannot_supply_an_ambiguous_or_non_file_digest_record() {
    let fx = Fixture::new();
    let options = compose_options(&fx);
    let store = init_store(&fx, &[], &[]);
    for bytes in [
        newc(&[
            (RECORD, 0o100644, b""),
            ("/opt/kagiroi/./rootfs-file-digests-v1.txt", 0o100644, b""),
        ]),
        newc(&[(RECORD, 0o120777, b"other")]),
        newc(&[(RECORD, 0o040755, b"")]),
    ] {
        write_base_archive(&options.base_dir, &bytes);
        assert!(compose_rootfs(&store, &options).is_err());
        assert!(!options.out_dir.exists());
    }
}

#[test]
fn command_ancestors_in_the_plan_must_be_directories() {
    let fx = Fixture::new();
    let mut options = compose_options(&fx);
    options.store_only = true;
    let pkg = fx
        .pack_fhs_tar(
            "clash",
            &fhs_manifest("clash", "", ""),
            &[file_member("usr/local/bin", b"file", 0o644)],
            KeyChoice::Dev,
        )
        .unwrap();
    let store = init_store(&fx, &[pkg], &[fx.pack_tool()]);
    let err = compose_rootfs(&store, &options).unwrap_err();
    assert_eq!(error_code(&err), Some("PKG_OVERLAY_CONFLICT"));
    assert!(!options.out_dir.exists());
}

#[test]
fn only_surviving_regular_inputs_feed_generators() {
    let fx = Fixture::new();
    let mut options = compose_options(&fx);
    let base = newc(&[
        (RECORD, 0o100644, b""),
        ("usr/share/ca-certificates/old.crt", 0o100644, b"OLD"),
    ]);
    write_base_archive(&options.base_dir, &base);
    let pkg = fx
        .pack_fhs_tar(
            "certs",
            &fhs_manifest("certs", "", "\n[setup]\ngenerate = [\"ca-bundle\"]\n"),
            &[
                file_member("usr/share/ca-certificates/keep.crt", b"KEEP", 0o644),
                file_member("usr/share/ca-certificates/skip.crt", b"SKIP", 0o644),
                link_member("usr/share/ca-certificates/old.crt", "keep.crt"),
            ],
            KeyChoice::Dev,
        )
        .unwrap();
    let store = init_store(&fx, &[pkg], &[]);
    options.omit = vec!["usr/share/ca-certificates/skip.crt".into()];
    compose_rootfs(&store, &options).unwrap();
    let file = options.out_dir.join("rootfs.cpio");
    let entries = scan_base(&file).unwrap();
    let bundle = entries
        .iter()
        .find(|e| e.name == "etc/ssl/certs/ca-certificates.crt")
        .unwrap();
    assert_eq!(read_base_data(&file, bundle).unwrap(), b"KEEP\n\n");
}

#[test]
fn placement_round_trips_quoted_and_escaped_entry_paths() {
    let fx = Fixture::new();
    let options = compose_options(&fx);
    let entry = r#"bin/quote"and\slash.kex"#;
    let body = app_manifest(
        "tool",
        "1.0",
        "kex",
        "native",
        r#"bin/quote\"and\\slash.kex"#,
    );
    let m = manifest(&fx.root, "quoted.toml", &body);
    let file = fx.path("tool.kex");
    write(&file, &kex_aarch64(b"tool"), 0o644);
    let out = fx.path("tool.kpkg");
    pack::pack(
        &m,
        &Input::File {
            path: file,
            as_path: entry.into(),
            executable: false,
        },
        &out,
        KeyChoice::Dev,
    )
    .unwrap();
    let store = init_store(&fx, &[], &[out]);
    compose_rootfs(&store, &options).unwrap();
    let archive = options.out_dir.join("rootfs.cpio");
    let entries = scan_base(&archive).unwrap();
    let placement = entries
        .iter()
        .find(|e| e.name == "opt/kagiroi/pkg-store/placement.toml")
        .unwrap();
    let text = String::from_utf8(read_base_data(&archive, placement).unwrap()).unwrap();
    let document = toml_subset::parse(&text).unwrap();
    assert_eq!(
        document.array_table("command")[0].get("target"),
        Some(&toml_subset::Value::Str(format!(
            "/opt/kagiroi/pkg/tool/{entry}"
        )))
    );
}
