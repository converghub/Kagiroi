use super::*;
use crate::compose::{BaseArchive, BaseEntry};

mod digests;
mod hardlinks;
mod placement;

fn scan_base(path: &Path) -> anyhow::Result<Vec<BaseEntry>> {
    BaseArchive::open(path)?.entries()
}

fn read_base_data(path: &Path, entry: &BaseEntry) -> anyhow::Result<Vec<u8>> {
    BaseArchive::open(path)?.read(entry)
}

#[test]
fn rootfs_compose_places_generation_packages_into_the_base_cpio() {
    use crate::compose::{ComposeOptions, PrefixPlacement, compose_rootfs};
    let fx = Fixture::new();
    let base = fx.path("base");
    base_rootfs(&base);
    let util = fx
        .pack_fhs_tar(
            "util",
            &fhs_manifest(
                "util",
                "",
                "\n[[user]]\nname = \"dawn\"\nuid = 1000\ngid = 1000\nhome = \"/tmp/dawn\"\nshell = \"/bin/sh\"\n",
            ),
            &[
                file_member("./usr/bin/old", b"new-old", 0o755),
                file_member("./usr/bin/grep", b"\x7fELF-grep", 0o755),
            ],
            KeyChoice::Dev,
        )
        .unwrap();
    let tool_manifest = app_manifest("tool", "1.0", "kex", "native", "bin/tool.kex");
    let file = fx.path("tool.kex");
    write(&file, &kex_aarch64(b"tool"), 0o644);
    let m = manifest(&fx.root, "tool.toml", &tool_manifest);
    let tool = fx.path("tool.kpkg");
    pack::pack(
        &m,
        &Input::File {
            path: file,
            as_path: "bin/tool.kex".into(),
            executable: false,
        },
        &tool,
        KeyChoice::Dev,
    )
    .unwrap();
    let store_root = fx.path("store");
    Store::init(&store_root, Arch::Aarch64, &[util], &[tool]).unwrap();
    let store = Store::open(&store_root).unwrap();

    // 上限を超えるなら、書く前に断る。
    let options = |out: &str, max_bytes: u64| ComposeOptions {
        base_dir: base.clone(),
        out_dir: fx.path(out),
        max_bytes,
        skip: Vec::new(),
        prefix: PrefixPlacement::Rootfs,
        system_generation: None,
        user_generation: None,
        store_only: false,
        omit: Vec::new(),
    };
    assert_eq!(
        code(compose_rootfs(&store, &options("too-small", 100))),
        "PKG_TOOL_ROOTFS_TOO_LARGE"
    );
    assert!(!fx.path("too-small").exists());

    compose_rootfs(&store, &options("out", 1 << 30)).unwrap();
    let cpio = fx.path("out/rootfs.cpio");
    let entries = scan_base(&cpio).unwrap();
    let get = |name: &str| {
        entries
            .iter()
            .rev()
            .find(|e| e.name == name)
            .unwrap()
            .clone()
    };
    let data = |name: &str| read_base_data(&cpio, &get(name)).unwrap();
    // usr/local と usr/local/bin を他人に開く。
    assert_eq!(get("usr/local").mode & 0o7777, 0o755);
    assert_eq!(get("usr/local/bin").mode & 0o7777, 0o755);
    // コマンドは usr/local/bin に通常のファイルで置き、パッケージの中はリンクにする。
    assert_eq!(get("usr/local/bin/tool").mode, 0o100755);
    assert_eq!(data("usr/local/bin/tool"), kex_aarch64(b"tool"));
    // fhs のパッケージは根に置き、同じパスは置き換える。
    assert_eq!(data("usr/bin/old"), b"new-old");
    assert_eq!(
        entries.iter().filter(|e| e.name == "usr/bin/old").count(),
        1
    );
    assert_eq!(
        String::from_utf8(data("etc/passwd")).unwrap(),
        "root:x:0:0:root:/root:/bin/bash\ndawn:x:1000:1000::/tmp/dawn:/bin/sh\n"
    );
    // ダイジェストの記録は、置き換えたパスの行を新しくし、足したファイルの行を足す。
    let record = String::from_utf8(data("opt/kagiroi/rootfs-file-digests-v1.txt")).unwrap();
    for line in record.lines() {
        let mut parts = line.splitn(3, ' ');
        let (sha, size, path) = (
            parts.next().unwrap(),
            parts.next().unwrap(),
            parts.next().unwrap(),
        );
        let bytes = data(path.trim_start_matches('/'));
        assert_eq!(Sha256Digest::of(&bytes).to_hex(), sha, "{path}");
        assert_eq!(bytes.len().to_string(), size, "{path}");
    }
    assert!(record.contains(" /usr/local/bin/tool\n"));
    assert!(!record.contains("opt/kagiroi/rootfs-file-digests-v1.txt"));
    // prefix のパッケージを置き場のディスクに残す。
    let disk = ComposeOptions {
        prefix: PrefixPlacement::StoreDisk,
        ..options("disk", 1 << 30)
    };
    compose_rootfs(&store, &disk).unwrap();
    let disk_cpio = fx.path("disk/rootfs.cpio");
    let disk_entries = scan_base(&disk_cpio).unwrap();
    // 世代の写しと置き場のディスクを見せるフォルダーのためには、土台の 0700 を開かない。
    for private in ["opt", "opt/kagiroi"] {
        let entry = disk_entries.iter().find(|e| e.name == private).unwrap();
        assert_eq!(entry.mode & 0o7777, 0o700, "{private}");
    }
    assert!(disk_entries.iter().any(|e| e.name == "opt/kagiroi/pkg"));
    assert!(
        !disk_entries
            .iter()
            .any(|e| e.name.starts_with("opt/kagiroi/pkg/"))
    );
    // 置き場だけから組む: もとの rootfs の中身（lib64、もとの passwd の行）は入らない。
    let only = ComposeOptions {
        store_only: true,
        ..options("only", 1 << 30)
    };
    compose_rootfs(&store, &only).unwrap();
    let only_cpio = fx.path("only/rootfs.cpio");
    let only_entries = scan_base(&only_cpio).unwrap();
    assert!(!only_entries.iter().any(|e| e.name == "lib64"));
    let passwd = only_entries
        .iter()
        .find(|e| e.name == "etc/passwd")
        .unwrap();
    assert_eq!(
        read_base_data(&only_cpio, passwd).unwrap(),
        b"dawn:x:1000:1000::/tmp/dawn:/bin/sh\n"
    );
    // もとの rootfs でリンクのパスの下に置こうとすると断る。
    let bad = fx
        .pack_fhs_tar(
            "lib64pkg",
            &fhs_manifest("lib64pkg", "", ""),
            &[file_member("./lib64/ld.so", b"ld", 0o755)],
            KeyChoice::Dev,
        )
        .unwrap();
    store.commit(Profile::User, &[bad], &[]).unwrap();
    assert_eq!(
        code(compose_rootfs(&store, &options("out3", 1 << 30))),
        "PKG_OVERLAY_CONFLICT"
    );
}

fn compose_options(fx: &Fixture) -> crate::compose::ComposeOptions {
    let base_dir = fx.path("base");
    base_rootfs(&base_dir);
    crate::compose::ComposeOptions {
        base_dir,
        out_dir: fx.path("out"),
        max_bytes: crate::compose::BROKER_ROOTFS_LIMIT,
        skip: Vec::new(),
        prefix: crate::compose::PrefixPlacement::Rootfs,
        system_generation: None,
        user_generation: None,
        store_only: false,
        omit: Vec::new(),
    }
}

fn init_store(fx: &Fixture, system: &[PathBuf], user: &[PathBuf]) -> Store {
    let root = fx.path("store");
    Store::init(&root, Arch::Aarch64, system, user).unwrap();
    Store::open(&root).unwrap()
}

#[test]
fn cpio_offsets_use_archive_names_before_stripping_dot_slash() {
    let fx = Fixture::new();
    let file = fx.path("input.cpio");
    let entries: &[(&str, u32, &[u8])] = &[
        ("./a", 0o100644, b"body"),
        ("./ab", 0o100644, b"second"),
        ("./abc", 0o100644, b"third"),
        ("./abcd", 0o100644, b"fourth"),
        ("./日本語", 0o100644, b"fifth"),
    ];
    fs::write(&file, newc(entries)).unwrap();
    let index = scan_base(&file).unwrap();
    assert_eq!(index.len(), entries.len());
    for (entry, (name, _, expected)) in index.iter().zip(entries) {
        assert_eq!(entry.name, name.trim_start_matches("./"));
        assert_eq!(read_base_data(&file, entry).unwrap(), *expected, "{name}");
    }
}

#[test]
fn cpio_rejects_unrepresentable_names_and_nonempty_trailers() {
    let fx = Fixture::new();
    let file = fx.path("invalid.cpio");
    let too_long = "x".repeat(abi::boot_archive::MAX_PATH_BYTES + 1);
    let missing_slash = "x".repeat(abi::boot_archive::MAX_PATH_BYTES);
    for (name, data) in [
        ("a\0b", &b""[..]),
        (too_long.as_str(), b""),
        (missing_slash.as_str(), b""),
        ("TRAILER!!!", b"x"),
    ] {
        fs::write(&file, newc(&[(name, 0o100644, data)])).unwrap();
        assert!(
            scan_base(&file).is_err(),
            "accepted name of length {}",
            name.len()
        );
    }
}

#[test]
fn omit_keeps_a_real_file_for_every_group_of_remaining_duplicates() {
    use crate::compose::compose_rootfs;
    let fx = Fixture::new();
    let mut options = compose_options(&fx);
    let big = vec![9; 70_000];
    let package = fx
        .pack_fhs_tar(
            "drivers",
            &fhs_manifest("drivers", "", ""),
            &[
                file_member("./usr/lib/a", &big, 0o644),
                file_member("./usr/lib/b", &big, 0o644),
                file_member("./usr/lib/c", &big, 0o644),
            ],
            KeyChoice::Dev,
        )
        .unwrap();
    let store = init_store(&fx, &[package], &[]);
    options.omit.push("usr/lib/a".to_string());
    for keep_c in [true, false] {
        if !keep_c {
            options.out_dir = fx.path("last");
            options.omit.push("usr/lib/c".to_string());
        }
        let report = compose_rootfs(&store, &options).unwrap();
        let file = options.out_dir.join("rootfs.cpio");
        let entries = scan_base(&file).unwrap();
        let get = |path: &str| entries.iter().find(|e| e.name == path);
        assert!(get("usr/lib/a").is_none());
        let remaining = get("usr/lib/b").unwrap();
        assert_eq!(remaining.mode, 0o100644);
        assert_eq!(read_base_data(&file, remaining).unwrap(), big);
        let record = get("opt/kagiroi/rootfs-file-digests-v1.txt").unwrap();
        let rows = String::from_utf8(read_base_data(&file, record).unwrap()).unwrap();
        assert!(rows.contains(&format!(
            "{} 70000 /usr/lib/b\n",
            Sha256Digest::of(&big).to_hex()
        )));
        assert!(!rows.contains(" /usr/lib/a\n") && !rows.contains(" /usr/lib/c\n"));
        assert_eq!(report["deduplicated_as_links"]["files"], u64::from(keep_c));
        assert_eq!(
            report["deduplicated_as_links"]["bytes_saved"],
            u64::from(keep_c) * 70_000
        );
        if keep_c {
            let link = get("usr/lib/c").unwrap();
            assert_eq!(link.mode, 0o120777);
            assert_eq!(read_base_data(&file, link).unwrap(), b"b");
        } else {
            assert!(get("usr/lib/c").is_none());
        }
    }
}

#[test]
fn omitting_a_command_preserves_the_prefix_file_and_removes_its_launcher() {
    use crate::compose::{PrefixPlacement, compose_rootfs};
    let fx = Fixture::new();
    let mut options = compose_options(&fx);
    let text = app_manifest("tool", "1.0", "kex", "native", "bin/tool.kex") + "app = \"Tool\"\n";
    let file = fx.path("tool.kex");
    write(&file, &kex_aarch64(b"tool"), 0o644);
    let package = fx.path("tool.kpkg");
    let input = Input::File {
        path: file,
        as_path: "bin/tool.kex".into(),
        executable: false,
    };
    pack::pack(
        &manifest(&fx.root, "tool.toml", &text),
        &input,
        &package,
        KeyChoice::Dev,
    )
    .unwrap();
    let store = init_store(&fx, &[], &[package]);
    let desktop = "usr/share/applications/kagiroi-pkg-tool-tool.desktop";
    for (index, (prefix, omit, keep_command)) in [
        (PrefixPlacement::Rootfs, "usr/local/bin/tool", false),
        (PrefixPlacement::StoreDisk, "usr/local/bin", false),
        (PrefixPlacement::StoreDisk, "/usr/local/bin/", false),
        (PrefixPlacement::Rootfs, "./usr/local/bin/tool", false),
        (PrefixPlacement::Rootfs, desktop, true),
    ]
    .into_iter()
    .enumerate()
    {
        options.out_dir = fx.path(&format!("out-{index}"));
        options.prefix = prefix;
        options.omit = vec![omit.to_string()];
        let report = compose_rootfs(&store, &options).unwrap();
        let cpio = options.out_dir.join("rootfs.cpio");
        let entries = scan_base(&cpio).unwrap();
        let get = |path: &str| entries.iter().find(|e| e.name == path);
        assert_eq!(get("usr/local/bin/tool").is_some(), keep_command);
        assert!(get(desktop).is_none());
        assert_eq!(
            report["commands"].as_array().unwrap().len(),
            usize::from(keep_command)
        );
        assert_eq!(report["desktop_files"], serde_json::json!([]));
        let placement = get("opt/kagiroi/pkg-store/placement.toml").unwrap();
        let text = String::from_utf8(read_base_data(&cpio, placement).unwrap()).unwrap();
        assert_eq!(text.contains("[[command]]"), keep_command);
        if prefix == PrefixPlacement::Rootfs && !keep_command {
            let file = get("opt/kagiroi/pkg/tool/bin/tool.kex").unwrap();
            assert_eq!(file.mode & 0o170000, 0o100000);
            assert_eq!(read_base_data(&cpio, file).unwrap(), kex_aarch64(b"tool"));
        }
    }
}

#[test]
fn shared_tree_is_mirrored_once_with_both_manifests() {
    use crate::compose::compose_rootfs;
    let fx = Fixture::new();
    let options = compose_options(&fx);
    let packages = ["first", "second"].map(|name| {
        fx.pack_fhs_tar(
            name,
            &fhs_manifest(name, "", ""),
            &[file_member("./etc/shared", b"common", 0o644)],
            KeyChoice::Dev,
        )
        .unwrap()
    });
    let store = init_store(&fx, &packages, &[]);
    let report = compose_rootfs(&store, &options).unwrap();
    assert_eq!(report["fhs_packages"].as_array().unwrap().len(), 2);
    let file = options.out_dir.join("rootfs.cpio");
    let entries = scan_base(&file).unwrap();
    assert_eq!(
        entries
            .iter()
            .filter(|e| e.name.starts_with("opt/kagiroi/pkg-store/trees/"))
            .count(),
        1
    );
    for package in packages {
        let bytes = fs::read(package.join(MANIFEST_FILE)).unwrap();
        let id = Sha256Digest::of(&bytes).to_store_name();
        let path = format!("opt/kagiroi/pkg-store/packages/{id}");
        for name in [MANIFEST_FILE, SIGNATURE_FILE] {
            let entry = entries
                .iter()
                .find(|e| e.name == format!("{path}/{name}"))
                .unwrap();
            assert_eq!(
                read_base_data(&file, entry).unwrap(),
                fs::read(package.join(name)).unwrap()
            );
        }
    }
}

#[test]
fn invalid_account_databases_are_not_replaced_with_empty_files() {
    use crate::compose::compose_rootfs;
    let fx = Fixture::new();
    let options = compose_options(&fx);
    let accounts = "\n[[user]]\nname = \"dawn\"\nuid = 1000\ngid = 1000\nhome = \"/tmp/dawn\"\nshell = \"/bin/sh\"\n\n[[group]]\nname = \"dawn\"\ngid = 1000\n";
    let package = fx
        .pack_fhs_tar(
            "accounts",
            &fhs_manifest("accounts", "", accounts),
            &[file_member("./etc/example", b"example", 0o644)],
            KeyChoice::Dev,
        )
        .unwrap();
    let store = init_store(&fx, &[package], &[]);
    for name in ["etc/passwd", "etc/group"] {
        for (mode, data) in [(0o100644, &b"\xff\n"[..]), (0o120777, b"elsewhere")] {
            let cpio = newc(&[
                (name, mode, data),
                ("opt/kagiroi/rootfs-file-digests-v1.txt", 0o100644, b""),
            ]);
            write_base_archive(&options.base_dir, &cpio);
            let err = compose_rootfs(&store, &options).unwrap_err();
            assert!(format!("{err:#}").contains(name), "{err:#}");
            assert!(!options.out_dir.exists());
        }
    }
}

#[test]
fn composition_uses_guest_paths_for_base_entries_digests_and_omissions() {
    use crate::compose::compose_rootfs;
    let fx = Fixture::new();
    let mut options = compose_options(&fx);
    let store = init_store(&fx, &[], &[]);
    let record = "opt/kagiroi/rootfs-file-digests-v1.txt";
    let rows = format!(
        "{} 1 /usr/bin/a\n{} 1 /usr/binary\n",
        Sha256Digest::of(b"a").to_hex(),
        Sha256Digest::of(b"b").to_hex()
    );
    let base = newc(&[
        (
            "/opt/kagiroi/rootfs-file-digests-v1.txt",
            0o100644,
            rows.as_bytes(),
        ),
        ("../usr//./old/../bin/a", 0o100755, b"a"),
        ("/usr/binary", 0o100644, b"b"),
    ]);
    write_base_archive(&options.base_dir, &base);
    for (index, omit) in ["/usr/bin", "./usr/bin/", "usr/bin"]
        .into_iter()
        .enumerate()
    {
        options.out_dir = fx.path(&format!("out-{index}"));
        options.omit = vec![omit.to_string()];
        let report = compose_rootfs(&store, &options).unwrap();
        assert_eq!(report["omitted"]["base_entries"], 1);
        let file = options.out_dir.join("rootfs.cpio");
        let entries = scan_base(&file).unwrap();
        assert!(!entries.iter().any(|e| e.name == "usr/bin/a"));
        let read = |path: &str| {
            read_base_data(&file, entries.iter().find(|e| e.name == path).unwrap()).unwrap()
        };
        assert_eq!(read("usr/binary"), b"b");
        let text = String::from_utf8(read(record)).unwrap();
        assert!(!text.contains(" /usr/bin/a\n"));
        assert!(text.contains(" /usr/binary\n"));
    }
}

#[test]
fn invalid_omit_paths_do_not_publish_a_misleading_package_report() {
    let fx = Fixture::new();
    let mut options = compose_options(&fx);
    let store = init_store(&fx, &[], &[]);
    for path in ["", ".", "/", "../etc", "bin\nbad", "a/../b"] {
        options.omit = vec![path.into()];
        assert!(
            crate::compose::compose_rootfs(&store, &options).is_err(),
            "{path:?}"
        );
        assert!(!options.out_dir.exists());
    }
}

#[test]
fn new_entries_do_not_reuse_inodes_when_the_largest_number_is_taken() {
    let fx = Fixture::new();
    let options = compose_options(&fx);
    let store = init_store(&fx, &[], &[]);
    let mut cpio = fs::read(options.base_dir.join("rootfs.cpio")).unwrap();
    cpio[6..14].copy_from_slice(b"ffffffff");
    write_base_archive(&options.base_dir, &cpio);
    crate::compose::compose_rootfs(&store, &options).unwrap();
    let entries = scan_base(&options.out_dir.join("rootfs.cpio")).unwrap();
    let inodes: std::collections::BTreeSet<_> = entries.iter().map(|entry| entry.ino).collect();
    assert!(inodes.contains(&u32::MAX));
    assert!(!inodes.contains(&0));
    assert_eq!(inodes.len(), entries.len());
}

/// 世代の内容とポインターの ID が一致していても、説明書きと前の世代は個別に確かめる。
#[test]
fn export_checks_the_selected_generation_against_its_manifests_and_history() {
    use crate::compose::compose_rootfs;
    use kagiroi_pkg_format::GenerationPointer;

    for mismatch in ["name", "version", "previous"] {
        let fx = Fixture::new();
        let mut options = compose_options(&fx);
        let store = init_store(&fx, &[], &[fx.pack_hello("1.0", b"v1")]);
        store
            .commit(Profile::User, &[fx.pack_hello("2.0", b"v2")], &[])
            .unwrap();
        let (mut generation, _) = store.current(Profile::User).unwrap();
        let expected = match mismatch {
            "name" => {
                generation.packages[0].name = "different".into();
                "PKG_GENERATION_PACKAGE_MISMATCH"
            }
            "version" => {
                generation.packages[0].version = "3.0".into();
                "PKG_GENERATION_PACKAGE_MISMATCH"
            }
            _ => {
                generation.previous.as_mut().unwrap().id = Sha256Digest::of(b"wrong");
                "PKG_GENERATION_CHAIN"
            }
        };
        let pointer = GenerationPointer {
            profile: Profile::User,
            number: generation.number,
            id: generation.id(),
        };
        let dir = store.root().join("profiles/user");
        let path = dir.join(format!("generations/{}.toml", pointer.number));
        make_writable(&path);
        fs::write(path, generation.to_canonical()).unwrap();
        fs::write(dir.join("current"), pointer.to_canonical()).unwrap();
        for explicit in [None, Some(pointer.number)] {
            options.user_generation = explicit;
            let err = compose_rootfs(&store, &options).unwrap_err();
            assert_eq!(error_code(&err), Some(expected), "{err:#}");
            assert!(!options.out_dir.exists());
        }
        let out = fx.path("root.tar");
        assert_eq!(
            error_code(&export_root(&store, &out, &[]).unwrap_err()),
            Some(expected)
        );
        assert!(!out.exists());
        options.user_generation = Some(1);
        let report = compose_rootfs(&store, &options).unwrap();
        assert_eq!(report["user_generation"]["number"], 1);
    }
}
