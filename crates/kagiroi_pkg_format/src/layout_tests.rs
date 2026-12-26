//! `fhs` の置き方、特別な権限、準備の宣言、deb の出どころ、`data`、重ね合わせ、固定した一覧の試験。
use crate::deb_list::{DebEntry, DebList};
use crate::digest::Sha256Digest;
use crate::format_tests::same_as_reference_toml;
use crate::manifest::{Layout, Manifest, PackageKind};
use crate::overlay::{OverlayInput, overlay};
use crate::setup::Generator;
use crate::tree::{Tree, TreeEntry, TreeEntryKind};
use std::string::{String, ToString};
use std::vec::Vec;
use std::{format, vec};

fn list_id() -> Sha256Digest {
    Sha256Digest::of(b"list")
}

/// Chromium の形に近い fhs の説明書き（試験用の値）。
fn chromium_like() -> String {
    format!(
        r#"format = "kagiroi-package-v1"
name = "chromium-sandbox"
version = "156.0.8078.114-1-deb12u1"
kind = "elf"
arch = "aarch64"
runtime = "linux"
apply = "next-launch"
layout = "fhs"
replaces = ["libc6", "base-files"]

[source]
type = "deb"
list = "{list}"
debs = ["chromium-sandbox"]
exclude = ["usr/share/man", "usr/share/doc"]

[caps]
setuid = ["usr/lib/chromium/chrome-sandbox"]

[setup]
generate = ["mime-database", "ca-bundle"]

[[user]]
name = "dawn"
uid = 1000
gid = 1000
gecos = "Dawn"
home = "/tmp/dawn"
shell = "/bin/sh"

[[group]]
name = "dawn"
gid = 1000

[[dir]]
path = "dev/shm"
mode = "1777"

[[empty_file]]
path = "dev/null"
mode = "0666"
"#,
        list = list_id()
    )
}

fn with_tree(text: &str, tree: &Tree) -> Manifest {
    let mut manifest = Manifest::parse_authoring(text).unwrap();
    manifest.tree = Some(tree.digest());
    manifest
}

fn dir(path: &str) -> TreeEntry {
    TreeEntry {
        path: path.to_string(),
        kind: TreeEntryKind::Directory,
    }
}

fn file(path: &str, content: &[u8], executable: bool) -> TreeEntry {
    TreeEntry {
        path: path.to_string(),
        kind: TreeEntryKind::File {
            size: content.len() as u64,
            sha256: Sha256Digest::of(content),
            executable,
        },
    }
}

fn dirs(paths: &[&str]) -> Vec<TreeEntry> {
    paths.iter().map(|p| dir(p)).collect()
}

fn sandbox_tree(executable: bool) -> Tree {
    let mut entries = dirs(&["usr", "usr/lib", "usr/lib/chromium", "dev"]);
    entries.push(file(
        "usr/lib/chromium/chrome-sandbox",
        b"\x7fELF-sandbox",
        executable,
    ));
    Tree::new(entries).unwrap()
}

#[test]
fn fhs_manifest_round_trips_with_every_new_section() {
    let tree = sandbox_tree(true);
    let manifest = with_tree(&chromium_like(), &tree);
    assert_eq!(manifest.layout, Layout::Fhs);
    assert_eq!(manifest.replaces, ["base-files", "libc6"]);
    assert!(manifest.requires_signature());
    assert_eq!(
        manifest.setup.generate,
        [Generator::CaBundle, Generator::MimeDatabase]
    );
    manifest.validate_with_tree(&tree).unwrap();
    let canonical = manifest.to_canonical().unwrap();
    same_as_reference_toml(&canonical);
    assert_eq!(
        Manifest::parse_canonical(canonical.as_bytes()).unwrap(),
        manifest
    );
    // 求めた権限と準備の宣言は ID に入る。
    let mut no_setuid = manifest.clone();
    no_setuid.caps.setuid.clear();
    assert_ne!(
        no_setuid.package_id().unwrap(),
        manifest.package_id().unwrap()
    );
    let mut other_mode = manifest.clone();
    other_mode.setup.dirs[0].mode = 0o1770;
    assert_ne!(
        other_mode.package_id().unwrap(),
        manifest.package_id().unwrap()
    );
}

#[test]
fn special_modes_must_point_at_executable_files_in_the_tree() {
    let manifest = Manifest::parse_authoring(&chromium_like()).unwrap();
    assert_eq!(
        manifest
            .validate_with_tree(&sandbox_tree(false))
            .unwrap_err()
            .code(),
        "PKG_TREE_ENTRY_NOT_EXECUTABLE"
    );
    let missing = Tree::new(dirs(&["usr", "dev"])).unwrap();
    assert_eq!(
        manifest.validate_with_tree(&missing).unwrap_err().code(),
        "PKG_TREE_ENTRY_MISSING"
    );
    let mut entries = dirs(&["usr", "usr/lib", "usr/lib/chromium", "dev"]);
    entries.push(TreeEntry {
        path: "usr/lib/chromium/chrome-sandbox".into(),
        kind: TreeEntryKind::Symlink {
            target: "real".into(),
        },
    });
    let via_link = Tree::new(entries).unwrap();
    assert_eq!(
        manifest.validate_with_tree(&via_link).unwrap_err().code(),
        "PKG_TREE_ENTRY_NOT_FILE"
    );
    let mut entries = sandbox_tree(true).entries().to_vec();
    entries.push(file("dev/null", b"", false));
    let occupied = Tree::new(entries).unwrap();
    assert_eq!(
        manifest.validate_with_tree(&occupied).unwrap_err().code(),
        "PKG_CONFLICT"
    );
    // setuid は elf だけ、data は caps を持たない。
    let data = chromium_like()
        .replace("kind = \"elf\"", "kind = \"data\"")
        .replace("runtime = \"linux\"", "runtime = \"none\"");
    assert_eq!(
        Manifest::parse_authoring(&data).unwrap_err().code(),
        "PKG_CONFLICT"
    );
}

#[test]
fn overlay_keeps_readonly_declarations_of_the_owner_only() {
    let mut entries = dirs(&["usr", "usr/share"]);
    entries.push(file("usr/share/keymap", b"k", false));
    let tree = tree_of(entries);
    let mut owner = fhs_package("owner", "");
    owner.setup.readonly = vec!["usr/share/keymap".into()];
    let other_tree = tree_of(dirs(&["usr"]));
    let other = fhs_package("other", "");
    let merged = overlay(&[
        OverlayInput {
            manifest: &other,
            tree: &other_tree,
        },
        OverlayInput {
            manifest: &owner,
            tree: &tree,
        },
    ])
    .unwrap();
    assert_eq!(merged.readonly, ["usr/share/keymap"]);
    // 別のパッケージのファイルを読み取り専用と宣言すると断る。
    let mut thief = fhs_package("thief", "");
    thief.setup.readonly = vec!["usr/share/keymap".into()];
    assert_eq!(
        overlay(&[
            OverlayInput {
                manifest: &owner,
                tree: &tree,
            },
            OverlayInput {
                manifest: &thief,
                tree: &other_tree,
            },
        ])
        .unwrap_err()
        .code(),
        "PKG_OVERLAY_CONFLICT"
    );
}

/// 重ね合わせの試験用の fhs のパッケージ。
fn fhs_package(name: &str, extra: &str) -> Manifest {
    Manifest::parse_authoring(&format!(
        "format = \"kagiroi-package-v1\"\nname = \"{name}\"\nversion = \"1\"\nkind = \"elf\"\n\
         arch = \"aarch64\"\nruntime = \"linux\"\napply = \"next-launch\"\nlayout = \"fhs\"\n{extra}\n\
         [source]\ntype = \"local-dev\"\n"
    ))
    .unwrap()
}

fn tree_of(entries: Vec<TreeEntry>) -> Tree {
    Tree::new(entries).unwrap()
}

#[test]
fn overlay_merges_same_content_and_rejects_different_content() {
    let libc = fhs_package("libc6", "");
    let other = fhs_package("other", "");
    let patched = fhs_package("libc6-kagiroi", "replaces = [\"libc6\"]");
    let mut base = dirs(&["lib", "lib/aarch64-linux-gnu", "usr"]);
    base.push(file("lib/aarch64-linux-gnu/libc.so.6", b"debian", true));
    let libc_tree = tree_of(base.clone());
    let same_tree = tree_of(base);
    let mut changed = dirs(&["lib", "lib/aarch64-linux-gnu"]);
    changed.push(file("lib/aarch64-linux-gnu/libc.so.6", b"patched", true));
    let changed_tree = tree_of(changed);

    // 同じ中身は許す。
    let merged = overlay(&[
        OverlayInput {
            manifest: &libc,
            tree: &libc_tree,
        },
        OverlayInput {
            manifest: &other,
            tree: &same_tree,
        },
    ])
    .unwrap();
    assert_eq!(
        merged.owner("lib/aarch64-linux-gnu/libc.so.6"),
        Some("libc6")
    );
    // 違う中身は断る。
    let err = overlay(&[
        OverlayInput {
            manifest: &libc,
            tree: &libc_tree,
        },
        OverlayInput {
            manifest: &other,
            tree: &changed_tree,
        },
    ])
    .unwrap_err();
    assert_eq!(err.code(), "PKG_OVERLAY_CONFLICT");
    // replaces を書いた側を使う。渡す順によらない。
    for order in [[0, 1], [1, 0]] {
        let inputs = [
            OverlayInput {
                manifest: &libc,
                tree: &libc_tree,
            },
            OverlayInput {
                manifest: &patched,
                tree: &changed_tree,
            },
        ];
        let merged = overlay(&[inputs[order[0]], inputs[order[1]]]).unwrap();
        assert_eq!(
            merged.owner("lib/aarch64-linux-gnu/libc.so.6"),
            Some("libc6-kagiroi")
        );
        assert_eq!(merged.packages, ["libc6", "libc6-kagiroi"]);
    }
    // フォルダーとリンクが重なるのは replaces があっても断る。
    let mut usrmerge = vec![TreeEntry {
        path: "lib".into(),
        kind: TreeEntryKind::Symlink {
            target: "usr/lib".into(),
        },
    }];
    usrmerge.push(dir("usr"));
    let link_pkg = fhs_package("usrmerge", "replaces = [\"libc6\"]");
    let link_tree = tree_of(usrmerge);
    assert_eq!(
        overlay(&[
            OverlayInput {
                manifest: &libc,
                tree: &libc_tree
            },
            OverlayInput {
                manifest: &link_pkg,
                tree: &link_tree
            },
        ])
        .unwrap_err()
        .code(),
        "PKG_OVERLAY_CONFLICT"
    );
}

#[test]
fn fhs_rules_reject_contradictions() {
    let base = chromium_like();
    let cases: Vec<(String, &str)> = vec![
        (
            base.replace("kind = \"elf\"", "kind = \"kex\"")
                .replace("runtime = \"linux\"", "runtime = \"native\""),
            "PKG_CONFLICT",
        ),
        (
            base.replace("layout = \"fhs\"", "layout = \"prefix\""),
            "PKG_CONFLICT",
        ),
        (
            base.replace("layout = \"fhs\"", "layout = \"tree\""),
            "PKG_INVALID_VALUE",
        ),
        (
            base.replace("mode = \"1777\"", "mode = \"4755\""),
            "PKG_INVALID_VALUE",
        ),
        (
            base.replace("mode = \"0666\"", "mode = \"1666\""),
            "PKG_INVALID_VALUE",
        ),
        (
            base.replace("\"ca-bundle\"", "\"run-postinst\""),
            "PKG_INVALID_VALUE",
        ),
        (
            base.replace(
                "replaces = [\"libc6\", \"base-files\"]",
                "replaces = [\"chromium-sandbox\"]",
            ),
            "PKG_CONFLICT",
        ),
        (
            base.replace("debs = [\"chromium-sandbox\"]", "debs = []"),
            "PKG_INVALID_VALUE",
        ),
        (
            base.replace(
                "exclude = [\"usr/share/man\", \"usr/share/doc\"]",
                "exclude = [\"/usr/share\"]",
            ),
            "PKG_INVALID_VALUE",
        ),
        (
            base.replace("name = \"dawn\"\nuid = 1000", "name = \"Dawn\"\nuid = 1000"),
            "PKG_INVALID_VALUE",
        ),
        (
            base.replace("home = \"/tmp/dawn\"", "home = \"/tmp/../dawn\""),
            "PKG_INVALID_VALUE",
        ),
        (
            format!(
                "{base}\n[[user]]\nname = \"other\"\nuid = 1000\ngid = 1\nhome = \"/\"\nshell = \"/bin/sh\"\n"
            ),
            "PKG_DUPLICATE",
        ),
        (
            format!("{base}\n[[dir]]\npath = \"dev/null\"\nmode = \"0755\"\n"),
            "PKG_DUPLICATE",
        ),
    ];
    for (text, code) in cases {
        let err = Manifest::parse_authoring(&text).unwrap_err();
        assert_eq!(err.code(), code, "{err}\n{text}");
    }
}

#[test]
fn deb_list_round_trips_and_rejects_duplicates() {
    let list = DebList::new(
        "chromium-bookworm-arm64".into(),
        "debian".into(),
        "bookworm".into(),
        "arm64".into(),
        "rootfs-packages-txt".into(),
        None,
        vec![
            deb("libnss3", "2:3.87.1-1"),
            deb("chromium-common", "156.0-1"),
        ],
    )
    .unwrap();
    assert_eq!(list.debs[0].package, "chromium-common");
    assert_eq!(
        list.get("libnss3").unwrap().basename(),
        "libnss3_2:3.87.1-1_arm64.deb"
    );
    let text = list.to_canonical();
    same_as_reference_toml(&text);
    assert_eq!(DebList::parse_canonical(text.as_bytes()).unwrap(), list);
    assert_eq!(list.id(), Sha256Digest::of(text.as_bytes()));
    let dup = DebList::new(
        "x".into(),
        "debian".into(),
        "bookworm".into(),
        "arm64".into(),
        "manual".into(),
        None,
        vec![deb("a1", "1"), deb("a1", "2")],
    );
    assert_eq!(dup.unwrap_err().code(), "PKG_DUPLICATE");
    assert_eq!(
        DebList::parse_canonical(
            text.replace("filename = \"pool", "filename = \"/pool")
                .as_bytes()
        )
        .unwrap_err()
        .code(),
        "PKG_INVALID_VALUE"
    );
}

#[test]
fn data_packages_have_no_entries_caps_or_runtime() {
    let fonts = Manifest::parse_authoring(FONTS).unwrap();
    assert_eq!(fonts.kind, PackageKind::Data);
    assert!(!fonts.requires_signature());
    for (text, code) in [
        (
            FONTS.replace("runtime = \"none\"", "runtime = \"native\""),
            "PKG_CONFLICT",
        ),
        (
            FONTS.replace("arch = \"any\"", "arch = \"wasm32\""),
            "PKG_CONFLICT",
        ),
        (
            format!("{FONTS}\n[[entry]]\npath = \"x\"\ncommand = \"x\"\n"),
            "PKG_CONFLICT",
        ),
        (format!("{FONTS}\n[caps]\ndisplay = true\n"), "PKG_CONFLICT"),
        (
            FONTS.replace("kind = \"data\"", "kind = \"elf\""),
            "PKG_CONFLICT",
        ),
    ] {
        let err = Manifest::parse_authoring(&text).unwrap_err();
        assert_eq!(err.code(), code, "{err}\n{text}");
    }
    // prefix のデータも書ける。fhs のライブラリ（elf）は入口なしでよい。
    Manifest::parse_authoring(&FONTS.replace("layout = \"fhs\"", "layout = \"prefix\"")).unwrap();
    let library = FONTS
        .replace("kind = \"data\"", "kind = \"elf\"")
        .replace("arch = \"any\"", "arch = \"aarch64\"")
        .replace("runtime = \"none\"", "runtime = \"linux\"");
    Manifest::parse_authoring(&library).unwrap();
    assert_eq!(
        Manifest::parse_authoring(&library.replace("layout = \"fhs\"", "layout = \"prefix\""))
            .unwrap_err()
            .code(),
        "PKG_CONFLICT"
    );
}

const FONTS: &str = r#"format = "kagiroi-package-v1"
name = "fonts-dejavu-core"
version = "2.37-6"
kind = "data"
arch = "any"
runtime = "none"
apply = "next-launch"
layout = "fhs"

[source]
type = "local-dev"
"#;

fn deb(package: &str, version: &str) -> DebEntry {
    DebEntry {
        package: package.into(),
        version: version.into(),
        filename: format!("pool/main/x/{package}/{package}_{version}_arm64.deb"),
        sha256: Sha256Digest::of(package.as_bytes()),
        size: 10,
    }
}

#[test]
fn readonly_declarations_round_trip_change_the_id_and_must_name_files() {
    // fhs: setuid と並べて書ける。正規の形では [setup] の generate のあとに readonly。
    let text = chromium_like().replace(
        "generate = [\"mime-database\", \"ca-bundle\"]",
        "generate = [\"mime-database\", \"ca-bundle\"]\nreadonly = [\"usr/share/kagiroi/dawn-us.xkb\", \"opt/kagiroi/readonly-exports-v1\"]",
    );
    let mut entries = sandbox_tree(true).entries().to_vec();
    entries.extend(dirs(&[
        "opt",
        "opt/kagiroi",
        "usr/share",
        "usr/share/kagiroi",
    ]));
    entries.push(file("opt/kagiroi/readonly-exports-v1", b"rows", false));
    entries.push(file("usr/share/kagiroi/dawn-us.xkb", b"keymap", false));
    let tree = tree_of(entries);
    let manifest = with_tree(&text, &tree);
    assert_eq!(
        manifest.setup.readonly,
        [
            "opt/kagiroi/readonly-exports-v1",
            "usr/share/kagiroi/dawn-us.xkb"
        ]
    );
    manifest.validate_with_tree(&tree).unwrap();
    let canonical = manifest.to_canonical().unwrap();
    same_as_reference_toml(&canonical);
    assert!(canonical.contains(
        "generate = [\"ca-bundle\", \"mime-database\"]\nreadonly = [\"opt/kagiroi/readonly-exports-v1\", \"usr/share/kagiroi/dawn-us.xkb\"]\n"
    ));
    assert_eq!(
        Manifest::parse_canonical(canonical.as_bytes()).unwrap(),
        manifest
    );
    // 許可は ID に入る（木のハッシュは変わらない）。
    let mut writable = manifest.clone();
    writable.setup.readonly.clear();
    assert_eq!(writable.tree, manifest.tree);
    assert_ne!(
        writable.package_id().unwrap(),
        manifest.package_id().unwrap()
    );
    // 置くときの許可: 0444、実行できるものは 0555、setuid は印を足す。
    assert_eq!(
        manifest.file_mode("usr/share/kagiroi/dawn-us.xkb", false),
        0o444
    );
    assert_eq!(
        manifest.file_mode("usr/share/kagiroi/dawn-us.xkb", true),
        0o555
    );
    assert_eq!(
        manifest.file_mode("usr/lib/chromium/chrome-sandbox", true),
        0o4755
    );
    assert_eq!(manifest.file_mode("usr/lib/other", false), 0o644);
    assert_eq!(crate::setup::file_mode(true, true, true, false), 0o4555);
    // 木に無いパス、リンク、フォルダーは断る。
    let missing = tree_of(sandbox_tree(true).entries().to_vec());
    assert_eq!(
        with_tree(&text, &missing)
            .validate_with_tree(&missing)
            .unwrap_err()
            .code(),
        "PKG_TREE_ENTRY_MISSING"
    );
    let mut linked = tree.entries().to_vec();
    linked.retain(|e| e.path != "usr/share/kagiroi/dawn-us.xkb");
    linked.push(TreeEntry {
        path: "usr/share/kagiroi/dawn-us.xkb".into(),
        kind: TreeEntryKind::Symlink {
            target: "../../../opt/kagiroi/readonly-exports-v1".into(),
        },
    });
    let linked = tree_of(linked);
    assert_eq!(
        with_tree(&text, &linked)
            .validate_with_tree(&linked)
            .unwrap_err()
            .code(),
        "PKG_TREE_ENTRY_NOT_FILE"
    );
    // 重複と、木の外のパスは読むときに断る。
    for (bad, code) in [
        (
            "readonly = [\"opt/kagiroi/readonly-exports-v1\", \"opt/kagiroi/readonly-exports-v1\"]",
            "PKG_DUPLICATE",
        ),
        ("readonly = [\"/etc/passwd\"]", "PKG_INVALID_VALUE"),
        ("readonly = [\"usr/../etc\"]", "PKG_INVALID_VALUE"),
    ] {
        let text = chromium_like().replace(
            "generate = [\"mime-database\", \"ca-bundle\"]",
            &format!("generate = [\"mime-database\", \"ca-bundle\"]\n{bad}"),
        );
        assert_eq!(
            Manifest::parse_authoring(&text).unwrap_err().code(),
            code,
            "{bad}"
        );
    }
    // prefix のパッケージ（準備は書けない）でも、読み取り専用だけは書ける。
    let prefix = Manifest::parse_authoring(
        "format = \"kagiroi-package-v1\"\nname = \"fonts\"\nversion = \"1\"\nkind = \"data\"\n\
         arch = \"any\"\nruntime = \"none\"\napply = \"next-launch\"\n\n\
         [source]\ntype = \"local-dev\"\n\n[setup]\nreadonly = [\"a.otf\"]\n",
    )
    .unwrap();
    assert_eq!(prefix.layout, Layout::Prefix);
    assert_eq!(prefix.setup.readonly, ["a.otf"]);
    assert_eq!(
        Manifest::parse_authoring(
            "format = \"kagiroi-package-v1\"\nname = \"fonts\"\nversion = \"1\"\nkind = \"data\"\n\
             arch = \"any\"\nruntime = \"none\"\napply = \"next-launch\"\n\n\
             [source]\ntype = \"local-dev\"\n\n[setup]\ngenerate = [\"ca-bundle\"]\n",
        )
        .unwrap_err()
        .code(),
        "PKG_CONFLICT"
    );
}

#[test]
fn overlay_merges_declarations_deterministically() {
    let sandbox_tree = sandbox_tree(true);
    let sandbox = with_tree(&chromium_like(), &sandbox_tree);
    let base = fhs_package("base", "");
    let mut base = base;
    base.setup.users.push(crate::setup::UserDecl {
        name: "root".into(),
        uid: 0,
        gid: 0,
        gecos: "root".into(),
        home: "/root".into(),
        shell: "/bin/bash".into(),
    });
    let base_tree = tree_of(dirs(&["dev", "etc", "tmp", "usr"]));
    let a = overlay(&[
        OverlayInput {
            manifest: &base,
            tree: &base_tree,
        },
        OverlayInput {
            manifest: &sandbox,
            tree: &sandbox_tree,
        },
    ])
    .unwrap();
    let b = overlay(&[
        OverlayInput {
            manifest: &sandbox,
            tree: &sandbox_tree,
        },
        OverlayInput {
            manifest: &base,
            tree: &base_tree,
        },
    ])
    .unwrap();
    assert_eq!(a, b);
    assert_eq!(a.tree().unwrap().digest(), b.tree().unwrap().digest());
    assert_eq!(a.setuid, ["usr/lib/chromium/chrome-sandbox"]);
    assert_eq!(
        crate::setup::passwd_text(&a.users),
        "root:x:0:0:root:/root:/bin/bash\ndawn:x:1000:1000:Dawn:/tmp/dawn:/bin/sh\n"
    );
    assert!(a.get("dev/shm").is_some());
    assert!(matches!(
        a.get("dev/null"),
        Some(TreeEntryKind::File { size: 0, .. })
    ));
    // 宣言から作るファイルは、もうあるパスには足せない。
    let mut c = a.clone();
    c.add_generated_file("etc/passwd", 1, Sha256Digest::of(b"x"), false, "passwd")
        .unwrap();
    assert_eq!(
        c.add_generated_file("etc/passwd", 1, Sha256Digest::of(b"y"), false, "passwd")
            .unwrap_err()
            .code(),
        "PKG_OVERLAY_CONFLICT"
    );
    // 同じ名前の利用者を違う内容で宣言すると断る。
    let mut clash = base.clone();
    clash.name = "clash".into();
    clash.setup.users[0].shell = "/bin/sh".into();
    assert_eq!(
        overlay(&[
            OverlayInput {
                manifest: &base,
                tree: &base_tree
            },
            OverlayInput {
                manifest: &clash,
                tree: &base_tree
            },
        ])
        .unwrap_err()
        .code(),
        "PKG_OVERLAY_CONFLICT"
    );
    // setuid のファイルを別のパッケージが replaces で置き換えると断る。
    let mut thief_entries = dirs(&["usr", "usr/lib", "usr/lib/chromium"]);
    thief_entries.push(file("usr/lib/chromium/chrome-sandbox", b"other", true));
    let thief_tree = tree_of(thief_entries);
    let thief = fhs_package("thief", "replaces = [\"chromium-sandbox\"]");
    assert_eq!(
        overlay(&[
            OverlayInput {
                manifest: &sandbox,
                tree: &sandbox_tree
            },
            OverlayInput {
                manifest: &thief,
                tree: &thief_tree
            },
        ])
        .unwrap_err()
        .code(),
        "PKG_OVERLAY_CONFLICT"
    );
}

#[test]
fn deb_sizes_must_round_trip_through_toml() {
    let mut entry = deb("libtest", "1.0");
    entry.size = i64::MAX as u64;
    let mut list = DebList::new(
        "tools".into(),
        "debian".into(),
        "bookworm".into(),
        "arm64".into(),
        "rootfs-packages-txt".into(),
        None,
        vec![entry],
    )
    .unwrap();
    let text = list.to_canonical();
    same_as_reference_toml(&text);
    assert_eq!(DebList::parse_canonical(text.as_bytes()).unwrap(), list);
    list.debs[0].size += 1;
    assert!(list.validate().is_err());
}
