use super::*;
use crate::collect::{Collector, open_tar_file};

fn collect_dir(dir: &Path, layout: Layout) -> anyhow::Result<kagiroi_pkg_format::Tree> {
    let temp = tempfile::tempdir().unwrap();
    let objects = Objects::create(temp.path()).unwrap();
    let mut collector = Collector::new(&objects, layout, &[]);
    collector.add_dir(dir)?;
    Ok(collector.finish()?.tree)
}

fn collect_tar(bytes: &[u8], layout: Layout) -> anyhow::Result<crate::collect::Collected> {
    let temp = tempfile::tempdir().unwrap();
    let objects = Objects::create(temp.path()).unwrap();
    let mut collector = Collector::new(&objects, layout, &[]);
    collector.add_tar(bytes, None)?;
    collector.finish()
}

fn gzip_tar(path: &Path, members: &[(&str, &[u8], u32)]) {
    let file = fs::File::create(path).unwrap();
    let gz = flate2::write::GzEncoder::new(file, flate2::Compression::default());
    let mut builder = tar::Builder::new(gz);
    for (name, bytes, mode) in members {
        let mut header = tar::Header::new_gnu();
        header.set_size(bytes.len() as u64);
        header.set_mode(*mode);
        header.set_entry_type(tar::EntryType::Regular);
        builder.append_data(&mut header, name, *bytes).unwrap();
    }
    builder.into_inner().unwrap().finish().unwrap();
}

#[test]
fn static_source_is_checked_against_the_downloaded_file() {
    let fx = Fixture::new();
    let tgz = fx.path("codex.tgz");
    let binary = elf_aarch64(b"codex");
    gzip_tar(
        &tgz,
        &[
            ("package/package.json", &b"{}"[..], 0o644),
            ("package/vendor/bin/codex", binary.as_slice(), 0o755),
        ],
    );
    let (_, digest) = hash_file(&tgz).unwrap();
    let body = |digest: &Sha256Digest| {
        format!(
            "format = \"kagiroi-package-v1\"\nname = \"codex\"\nversion = \"0.137.0\"\nkind = \"elf\"\n\
             arch = \"aarch64\"\nruntime = \"linux\"\napply = \"next-launch\"\n\n[source]\ntype = \"static\"\n\
             url = \"https://example.invalid/codex.tgz\"\ndigest = \"{digest}\"\n\n[[entry]]\n\
             path = \"vendor/bin/codex\"\ncommand = \"codex\"\n"
        )
    };
    let good = manifest(&fx.root, "codex.toml", &body(&digest));
    let input = Input::Tar {
        path: tgz.clone(),
        strip_prefix: Some("package".into()),
    };
    let packed = pack::pack(&good, &input, &fx.path("codex.kpkg"), KeyChoice::Dev).unwrap();
    assert_eq!(packed.tree.stats().files, 2);
    assert!(packed.tree.get("vendor/bin").is_some());

    let wrong = manifest(&fx.root, "codex-wrong.toml", &body(&Sha256Digest::of(b"x")));
    assert_eq!(
        code(pack::pack(
            &wrong,
            &input,
            &fx.path("w.kpkg"),
            KeyChoice::Dev
        )),
        "PKG_DIGEST_MISMATCH"
    );
    let dir_input = Input::Dir(fx.hello_dir(b"x"));
    assert_eq!(
        code(pack::pack(
            &good,
            &dir_input,
            &fx.path("d.kpkg"),
            KeyChoice::Dev
        )),
        "PKG_TOOL_STATIC_NEEDS_ARTIFACT"
    );
    let temp = tempfile::tempdir().unwrap();
    let objects = Objects::create(temp.path()).unwrap();
    let mut collector = Collector::new(&objects, Layout::Prefix, &[]);
    assert_eq!(
        code(collector.add_tar(open_tar_file(&tgz).unwrap(), Some("pkg"))),
        "PKG_TOOL_STRIP_PREFIX"
    );
    assert_eq!(
        code(pack::pack(
            &good,
            &input,
            &fx.path("codex.kpkg"),
            KeyChoice::Dev
        )),
        "PKG_TOOL_OUTPUT_EXISTS"
    );
}

#[test]
fn tar_members_that_escape_or_repeat_are_rejected() {
    use tar::EntryType::{Link, Regular};
    let regular = |name, data| Member {
        name,
        kind: Regular,
        data,
        link: None,
        mode: 0o644,
    };
    let cases: Vec<(&str, Vec<Member<'_>>, &str)> = vec![
        ("dotdot", vec![regular("../evil", b"x")], "PKG_TREE_PATH"),
        (
            "absolute",
            vec![regular("/etc/evil", b"x")],
            "PKG_TREE_PATH",
        ),
        (
            "link-out",
            vec![link_member("a", "/etc"), regular("a/passwd", b"x")],
            "PKG_TREE_SYMLINK",
        ),
        (
            "through-link",
            vec![
                regular("sub/x", b"x"),
                link_member("a", "sub"),
                regular("a/passwd", b"x"),
            ],
            "PKG_TREE_MISSING_PARENT",
        ),
        (
            "duplicate",
            vec![regular("bin/x", b"1"), regular("bin/x", b"2")],
            "PKG_TREE_DUPLICATE",
        ),
        (
            "dangling-hardlink",
            vec![Member {
                name: "b",
                kind: Link,
                data: b"",
                link: Some("a"),
                mode: 0o644,
            }],
            "PKG_TOOL_HARDLINK",
        ),
    ];
    for (name, members, expected) in cases {
        assert_eq!(
            code(collect_tar(&raw_tar(&members), Layout::Prefix)),
            expected,
            "{name}"
        );
    }
    let fx = Fixture::new();
    let dir = fx.path("escape-dir");
    fs::create_dir_all(&dir).unwrap();
    std::os::unix::fs::symlink("../../outside", dir.join("up")).unwrap();
    assert_eq!(code(collect_dir(&dir, Layout::Prefix)), "PKG_TREE_SYMLINK");
}

#[test]
fn setuid_files_must_be_declared_and_signed() {
    let fx = Fixture::new();
    let undeclared = fhs_manifest("sandbox", "", "");
    assert_eq!(
        code(fx.pack_fhs_tar("sandbox", &undeclared, &sandbox_members(), KeyChoice::Dev)),
        "PKG_TOOL_UNDECLARED_SPECIAL_MODE"
    );
    let declared = fhs_manifest(
        "sandbox",
        "",
        &format!("\n[caps]\nsetuid = [\"{SANDBOX}\"]\n"),
    );
    assert_eq!(
        code(fx.pack_fhs_tar(
            "sandbox2",
            &declared.replace("\"sandbox\"", "\"sandbox2\""),
            &sandbox_members(),
            KeyChoice::None
        )),
        "PKG_SIGNATURE_MISSING"
    );
    let out = fx
        .pack_fhs_tar(
            "sandbox3",
            &declared.replace("\"sandbox\"", "\"sandbox3\""),
            &sandbox_members(),
            KeyChoice::Dev,
        )
        .unwrap();
    // 署名を外したものは、setuid を求めるので読めない。
    let stripped = fx.path("stripped.kpkg");
    copy_dir(&out, &stripped);
    fs::remove_file(stripped.join(SIGNATURE_FILE)).unwrap();
    assert_eq!(
        code(pack::read_package(&stripped, TRUSTED_KEYS)),
        "PKG_SIGNATURE_MISSING"
    );
}

#[test]
fn packing_rejects_mismatches_with_the_manifest() {
    let fx = Fixture::new();
    let dir = fx.hello_dir(b"m");
    let pinned = app_manifest("hello", "1.0", "elf", "linux", "bin/hi").replace(
        "apply = \"next-launch\"",
        &format!(
            "apply = \"next-launch\"\ntree = \"{}\"",
            Sha256Digest::of(b"other")
        ),
    );
    let m = manifest(&fx.root, "pinned.toml", &pinned);
    assert_eq!(
        code(pack::pack(
            &m,
            &Input::Dir(dir.clone()),
            &fx.path("p.kpkg"),
            KeyChoice::Dev
        )),
        "PKG_DIGEST_MISMATCH"
    );
    let m = manifest(
        &fx.root,
        "missing.toml",
        &app_manifest("hello", "1.0", "elf", "linux", "bin/none"),
    );
    assert_eq!(
        code(pack::pack(
            &m,
            &Input::Dir(dir.clone()),
            &fx.path("q.kpkg"),
            KeyChoice::Dev
        )),
        "PKG_TREE_ENTRY_MISSING"
    );
    let m = manifest(
        &fx.root,
        "doc.toml",
        &app_manifest("hello", "1.0", "elf", "linux", "share/doc.txt"),
    );
    assert_eq!(
        code(pack::pack(
            &m,
            &Input::Dir(dir.clone()),
            &fx.path("r.kpkg"),
            KeyChoice::Dev
        )),
        "PKG_TREE_ENTRY_NOT_EXECUTABLE"
    );
    let m = manifest(
        &fx.root,
        "kex.toml",
        &app_manifest("hello", "1.0", "kex", "native", "bin/hello"),
    );
    assert_eq!(
        code(pack::pack(
            &m,
            &Input::Dir(dir.clone()),
            &fx.path("s.kpkg"),
            KeyChoice::Dev
        )),
        "PKG_ENTRY_MAGIC"
    );
    assert_eq!(
        code(fx.pack_server(KeyChoice::None, "unsigned.kpkg")),
        "PKG_SIGNATURE_MISSING"
    );
    let leftovers: Vec<_> = fs::read_dir(&fx.root)
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .filter(|n| n.starts_with(".pack") || n.ends_with(".kpkg"))
        .collect();
    assert!(leftovers.is_empty(), "{leftovers:?}");
}

#[test]
fn live_swap_services_pack_with_the_service_table() {
    let fx = Fixture::new();
    let dir = fx.path("in-counter");
    write(
        &dir.join("bin/counter.py"),
        b"#!/usr/bin/python3.11\nimport json\n",
        0o755,
    );
    let body = |kind: &str| {
        format!(
            "format = \"kagiroi-package-v1\"\nname = \"live-swap-counter\"\nversion = \"1.0.0\"\nkind = \"{kind}\"\n\
             arch = \"aarch64\"\nruntime = \"linux\"\napply = \"live-swap\"\nlayout = \"prefix\"\n\n\
             [source]\ntype = \"local-dev\"\n\n[[entry]]\npath = \"bin/counter.py\"\n\n\
             [service]\nprotocol = \"kagiroi.service.v1\"\nhealthy_checkpoints = 2\ntrial_secs = 20\nprogress_secs = 20\n"
        )
    };
    // server（runtime=linux）は署名が要る。入口は #! のスクリプトでよい。
    let m = manifest(&fx.root, "counter.toml", &body("server"));
    assert_eq!(
        code(pack::pack(
            &m,
            &Input::Dir(dir.clone()),
            &fx.path("unsigned.kpkg"),
            KeyChoice::None
        )),
        "PKG_SIGNATURE_MISSING"
    );
    let server = fx.path("counter.kpkg");
    let packed = pack::pack(&m, &Input::Dir(dir.clone()), &server, KeyChoice::Dev).unwrap();
    assert_eq!(packed.signer, kagiroi_pkg_format::Signer::Development);
    assert_eq!(packed.manifest.service.as_ref().unwrap().trial_secs, 20);
    // elf の版は署名なしで作れ、user の世代に入る。server は system の世代に入る。
    let m = manifest(&fx.root, "counter-elf.toml", &body("elf"));
    let elf = fx.path("counter-elf.kpkg");
    pack::pack(&m, &Input::Dir(dir.clone()), &elf, KeyChoice::None).unwrap();
    let store_root = fx.path("store");
    Store::init(&store_root, Arch::Aarch64, &[server], &[]).unwrap();
    let other_root = fx.path("store-elf");
    Store::init(&other_root, Arch::Aarch64, &[], &[elf]).unwrap();
    let store = Store::open(&store_root).unwrap();
    store.verify().unwrap();
    // KEX でない入口の server（native）は、今までどおり断る。
    let m = manifest(
        &fx.root,
        "native.toml",
        &body("server").replace("runtime = \"linux\"", "runtime = \"native\""),
    );
    assert_eq!(
        code(pack::pack(
            &m,
            &Input::Dir(dir),
            &fx.path("native.kpkg"),
            KeyChoice::Dev
        )),
        "PKG_CONFLICT"
    );
}
