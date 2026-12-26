//! 形式全体の試験。TOML の部分集合は `toml` 0.8 の解釈と照合する。
use crate::digest::Sha256Digest;
use crate::generation::{
    Generation, GenerationPackage, PreviousGeneration, Profile, check_successor,
};
use crate::manifest::{Manifest, PackageKind};
use crate::toml_subset::{self as subset, Document, Value};
use crate::tree::{Tree, TreeEntry, TreeEntryKind};
use std::string::{String, ToString};
use std::vec::Vec;
use std::{format, vec};

fn to_toml_value(value: &Value) -> ::toml::Value {
    match value {
        Value::Str(s) => ::toml::Value::String(s.clone()),
        Value::Int(i) => ::toml::Value::Integer(*i as i64),
        Value::Bool(b) => ::toml::Value::Boolean(*b),
        Value::Array(items) => ::toml::Value::Array(items.iter().map(to_toml_value).collect()),
    }
}

fn to_toml_table(table: &subset::Table) -> ::toml::Table {
    table
        .items
        .iter()
        .map(|(k, v)| (k.clone(), to_toml_value(v)))
        .collect()
}

fn to_toml(doc: &Document) -> ::toml::Value {
    let mut root = to_toml_table(&doc.root);
    for (name, table) in &doc.tables {
        root.insert(name.clone(), ::toml::Value::Table(to_toml_table(table)));
    }
    for (name, tables) in &doc.array_tables {
        root.insert(
            name.clone(),
            ::toml::Value::Array(
                tables
                    .iter()
                    .map(|t| ::toml::Value::Table(to_toml_table(t)))
                    .collect(),
            ),
        );
    }
    ::toml::Value::Table(root)
}

pub(crate) fn same_as_reference_toml(text: &str) {
    let ours = subset::parse(text).unwrap_or_else(|e| panic!("{e}\n{text}"));
    let reference: ::toml::Value = ::toml::from_str(text).expect("reference toml");
    assert_eq!(to_toml(&ours), reference, "{text}");
}

const AUTHORING: &str = r#"# Codex の例（試験用）
format = "kagiroi-package-v1"
name    = "codex"            # 名前
version = '0.137.0'
kind    = "elf"
arch    = "aarch64"
runtime = "linux"
apply   = "next-launch"

[source]
type   = "static"
url    = "https://example.invalid/codex-0.137.0-linux-arm64.tgz"
digest = "sha256:0000000000000000000000000000000000000000000000000000000000000001"

[caps]
net = [
  "auth.example.invalid:443",   # 並びは問わない
  "api.example.invalid:443",
]
fs  = ["work:rw", "home:rw",]

[[entry]]
command = "codex"
path    = "vendor/aarch64-unknown-linux-musl/bin/codex"

[[entry]]
path = "vendor/aarch64-unknown-linux-musl/bin/codex"
app  = "Codex \u00e9"
icon = "share/codex.png"
"#;

const CANONICAL_EXPECTED: &str = r#"format = "kagiroi-package-v1"
name = "codex"
version = "0.137.0"
kind = "elf"
arch = "aarch64"
runtime = "linux"
apply = "next-launch"
layout = "prefix"
tree = "sha256:00000000000000000000000000000000000000000000000000000000000000ff"

[source]
type = "static"
url = "https://example.invalid/codex-0.137.0-linux-arm64.tgz"
digest = "sha256:0000000000000000000000000000000000000000000000000000000000000001"

[caps]
fs = ["home:rw", "work:rw"]
net = ["api.example.invalid:443", "auth.example.invalid:443"]

[[entry]]
path = "vendor/aarch64-unknown-linux-musl/bin/codex"
command = "codex"

[[entry]]
path = "vendor/aarch64-unknown-linux-musl/bin/codex"
app = "Codex é"
icon = "share/codex.png"
"#;

fn tree_digest_ff() -> Sha256Digest {
    let mut bytes = [0u8; 32];
    bytes[31] = 0xff;
    Sha256Digest(bytes)
}

fn authoring() -> Manifest {
    Manifest::parse_authoring(AUTHORING).unwrap()
}

fn with_line(base: &str, line: &str) -> String {
    // 最初の表の見出しの前に 1 行足す（最上位の項目にする）。
    base.replacen("\n[source]", &format!("{line}\n\n[source]"), 1)
}

#[test]
fn subset_agrees_with_reference_toml() {
    same_as_reference_toml(AUTHORING);
    same_as_reference_toml(&AUTHORING.replace('\n', "\r\n"));
    same_as_reference_toml(CANONICAL_EXPECTED);
    same_as_reference_toml("a = \"tab\\there \\\"q\\\" \\\\ \\U0001F600\"\nb = 'lit\\eral'\n");
    same_as_reference_toml("n = 9223372036854775807\nt = true\nf = false\ne = []\n");
    same_as_reference_toml("[[x]]\n[[x]]\na = 1\n[y]\n");
    same_as_reference_toml("  # indented comment\n  k = \"v\"  # trailing\n");
}

#[test]
fn subset_rejects_invalid_toml() {
    for (text, code) in [
        ("a = 1\na = 2\n", "PKG_DUPLICATE_KEY"),
        ("[t]\n[t]\n", "PKG_DUPLICATE_TABLE"),
        ("[[t]]\n[t]\n", "PKG_DUPLICATE_TABLE"),
        ("t = 1\n[t]\n", "PKG_DUPLICATE_KEY"),
        ("a = \"open\n", "PKG_TOML_SYNTAX"),
        ("a = 1\rb = 2\n", "PKG_TOML_SYNTAX"),
        ("a = 01\n", "PKG_TOML_SYNTAX"),
        ("a = 1 b\n", "PKG_TOML_SYNTAX"),
        ("a = \"\\q\"\n", "PKG_TOML_SYNTAX"),
        ("a = 9223372036854775808\n", "PKG_TOML_SYNTAX"),
        ("a\n", "PKG_TOML_SYNTAX"),
        ("[t\n", "PKG_TOML_SYNTAX"),
    ] {
        assert!(::toml::from_str::<::toml::Value>(text).is_err(), "{text}");
        let err = subset::parse(text).unwrap_err();
        assert_eq!(err.code(), code, "{text:?}: {err}");
    }
}

#[test]
fn canonical_manifest_is_pinned_and_round_trips() {
    let mut manifest = authoring();
    assert_eq!(manifest.tree, None);
    assert!(manifest.to_canonical().is_err());
    manifest.tree = Some(tree_digest_ff());
    let canonical = manifest.to_canonical().unwrap();
    assert_eq!(canonical, CANONICAL_EXPECTED);
    same_as_reference_toml(&canonical);
    let reread = Manifest::parse_canonical(canonical.as_bytes()).unwrap();
    assert_eq!(reread, manifest);
    assert_eq!(
        reread.package_id().unwrap(),
        Sha256Digest::of(canonical.as_bytes())
    );
    // 正規でない書き方（注釈、順番、空白）は置き場では断る。
    for changed in [
        format!("# note\n{canonical}"),
        canonical.replace("name = \"codex\"\nversion", "version"),
        canonical.replace("kind = \"elf\"", "kind  = \"elf\""),
    ] {
        let err = Manifest::parse_canonical(changed.as_bytes()).unwrap_err();
        assert!(
            matches!(err.code(), "PKG_NON_CANONICAL" | "PKG_MISSING_KEY"),
            "{err}"
        );
    }
    // tree の無い説明書きは置き場に置けない。
    let no_tree = canonical.replace(&format!("tree = \"{}\"\n", tree_digest_ff()), "");
    assert_eq!(
        Manifest::parse_canonical(no_tree.as_bytes())
            .unwrap_err()
            .code(),
        "PKG_MISSING_KEY"
    );
}

#[test]
fn manifest_rejects_missing_unknown_and_mistyped_items() {
    let cases: Vec<(String, &str)> = vec![
        (
            AUTHORING.replace("name    = \"codex\"            # 名前\n", ""),
            "PKG_MISSING_KEY",
        ),
        (
            AUTHORING.replace("[source]\ntype   = \"static\"\n", "[source]\n"),
            "PKG_MISSING_KEY",
        ),
        (with_line(AUTHORING, "color = \"red\""), "PKG_UNKNOWN_KEY"),
        (
            format!("{AUTHORING}\n[extra]\na = 1\n"),
            "PKG_UNKNOWN_TABLE",
        ),
        (
            AUTHORING.replace("type   = \"static\"", "type = \"static\"\nmirror = \"x\""),
            "PKG_UNKNOWN_KEY",
        ),
        (
            AUTHORING.replace("version = '0.137.0'", "version = 137"),
            "PKG_WRONG_TYPE",
        ),
        (
            AUTHORING.replace("kagiroi-package-v1", "kagiroi-package-v2"),
            "PKG_UNSUPPORTED_FORMAT",
        ),
        (
            AUTHORING.replace("kind    = \"elf\"", "kind = \"deb\""),
            "PKG_INVALID_VALUE",
        ),
        (
            AUTHORING.replace("https://example", "http://example"),
            "PKG_INVALID_VALUE",
        ),
        (
            AUTHORING.replace("digest = \"sha256:", "digest = \""),
            "PKG_INVALID_VALUE",
        ),
        (
            AUTHORING.replace("\"api.example.invalid:443\"", "\"api.example.invalid:0\""),
            "PKG_INVALID_VALUE",
        ),
        (
            AUTHORING.replace("\"api.example.invalid:443\"", "\"API.example.invalid:443\""),
            "PKG_INVALID_VALUE",
        ),
        (
            AUTHORING.replace("\"work:rw\"", "\"root:rw\""),
            "PKG_INVALID_VALUE",
        ),
        (
            AUTHORING.replace("name    = \"codex\"", "name = \"Codex\""),
            "PKG_INVALID_VALUE",
        ),
        (
            AUTHORING.replace("command = \"codex\"", "command = \"codex\"\nargs = \"x\""),
            "PKG_UNKNOWN_KEY",
        ),
    ];
    for (text, code) in cases {
        let err = Manifest::parse_authoring(&text).unwrap_err();
        assert_eq!(err.code(), code, "{err}\n{text}");
    }
}

#[test]
fn what_a_package_does_and_what_is_new_are_one_short_line_each() {
    for key in ["about", "news"] {
        let said = |text: &str| {
            Manifest::parse_authoring(&with_line(AUTHORING, &format!("{key} = \"{text}\"")))
        };
        let manifest = said(&"字".repeat(60)).unwrap();
        assert!(manifest.about.is_some() != manifest.news.is_some());
        for wrong in [&*"字".repeat(61), "", " a", "a\\nb"] {
            assert!(said(wrong).is_err(), "{key} {wrong:?}");
        }
        // What is written on the disk still says it.
        let mut sealed = manifest.clone();
        sealed.tree = Some(tree_digest_ff());
        let text = sealed.to_canonical().unwrap();
        assert_eq!(Manifest::parse_canonical(text.as_bytes()).unwrap(), sealed);
    }
}

#[test]
fn manifest_rejects_contradictions_and_duplicates() {
    let cases: Vec<(String, &str)> = vec![
        (AUTHORING.replace("runtime = \"linux\"", "runtime = \"windows\""), "PKG_CONFLICT"),
        (AUTHORING.replace("runtime = \"linux\"", "runtime = \"custom\""), "PKG_CONFLICT"),
        (AUTHORING.replace("arch    = \"aarch64\"", "arch = \"wasm32\""), "PKG_CONFLICT"),
        (AUTHORING.replace("apply   = \"next-launch\"", "apply = \"live-swap\""), "PKG_CONFLICT"),
        (with_line(AUTHORING, "provides = \"linux\""), "PKG_CONFLICT"),
        (AUTHORING.replace("command = \"codex\"\n", ""), "PKG_CONFLICT"),
        (
            AUTHORING.replace("app  = \"Codex \\u00e9\"\n", "command = \"codex\"\n"),
            "PKG_DUPLICATE",
        ),
        (AUTHORING.replace("\"work:rw\"", "\"home:ro\""), "PKG_DUPLICATE"),
        (
            AUTHORING.replace("\"api.example.invalid:443\"", "\"auth.example.invalid:443\""),
            "PKG_DUPLICATE",
        ),
        (
            AUTHORING.replace("[source]\ntype   = \"static\"", "[source]\ntype = \"nix\"\nstore_path = \"/nix/store/abc-codex\"")
                .replace("digest = \"sha256:0000000000000000000000000000000000000000000000000000000000000001\"\n", "")
                .replace("kind    = \"elf\"", "kind = \"oci\""),
            "PKG_CONFLICT",
        ),
    ];
    for (text, code) in cases {
        let err = Manifest::parse_authoring(&text).unwrap_err();
        assert_eq!(err.code(), code, "{err}\n{text}");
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

fn dir(path: &str) -> TreeEntry {
    TreeEntry {
        path: path.to_string(),
        kind: TreeEntryKind::Directory,
    }
}

fn codex_tree(executable: bool, with_icon: bool) -> Tree {
    let mut entries = vec![
        dir("vendor"),
        dir("vendor/aarch64-unknown-linux-musl"),
        dir("vendor/aarch64-unknown-linux-musl/bin"),
        file(
            "vendor/aarch64-unknown-linux-musl/bin/codex",
            b"\x7fELF",
            executable,
        ),
        dir("share"),
    ];
    if with_icon {
        entries.push(file("share/codex.png", b"png", false));
    }
    Tree::new(entries).unwrap()
}

#[test]
fn manifest_is_checked_against_its_tree() {
    let manifest = authoring();
    manifest
        .validate_with_tree(&codex_tree(true, true))
        .unwrap();
    assert_eq!(
        manifest
            .validate_with_tree(&codex_tree(false, true))
            .unwrap_err()
            .code(),
        "PKG_TREE_ENTRY_NOT_EXECUTABLE"
    );
    assert_eq!(
        manifest
            .validate_with_tree(&codex_tree(true, false))
            .unwrap_err()
            .code(),
        "PKG_TREE_ENTRY_MISSING"
    );
    let mut pinned = authoring();
    pinned.tree = Some(tree_digest_ff());
    assert_eq!(
        pinned
            .validate_with_tree(&codex_tree(true, true))
            .unwrap_err()
            .code(),
        "PKG_DIGEST_MISMATCH"
    );
    pinned.tree = Some(codex_tree(true, true).digest());
    pinned.validate_with_tree(&codex_tree(true, true)).unwrap();
}

fn package(name: &str, kind: PackageKind, seed: &[u8]) -> GenerationPackage {
    GenerationPackage {
        name: name.to_string(),
        version: "1.0".to_string(),
        kind,
        id: Sha256Digest::of(seed),
    }
}

#[test]
fn generation_round_trips_and_keeps_numbers_increasing() {
    let first = Generation::new(
        Profile::User,
        1,
        None,
        vec![
            package("zed", PackageKind::Elf, b"z"),
            package("codex", PackageKind::Elf, b"c"),
        ],
    )
    .unwrap();
    assert_eq!(first.packages[0].name, "codex");
    let text = first.to_canonical();
    same_as_reference_toml(&text);
    assert_eq!(Generation::parse_canonical(text.as_bytes()).unwrap(), first);
    let second = Generation::new(
        Profile::User,
        2,
        Some(PreviousGeneration {
            number: 1,
            id: first.id(),
        }),
        vec![package("codex", PackageKind::Elf, b"c2")],
    )
    .unwrap();
    check_successor(&first, &first.id(), &second).unwrap();
    first
        .check_previous(|_, _| panic!("no predecessor"))
        .unwrap();
    second
        .check_previous(|profile, number| {
            assert_eq!((profile, number), (first.profile, first.number));
            Some(first.id())
        })
        .unwrap();
    assert_eq!(
        second.check_previous(|_, _| None).unwrap_err().code(),
        "PKG_GENERATION_CHAIN"
    );
    assert_eq!(
        check_successor(&first, &Sha256Digest::of(b"x"), &second)
            .unwrap_err()
            .code(),
        "PKG_GENERATION_CHAIN"
    );

    let backwards = Generation::new(
        Profile::User,
        2,
        Some(PreviousGeneration {
            number: 2,
            id: first.id(),
        }),
        vec![],
    );
    assert_eq!(backwards.unwrap_err().code(), "PKG_GENERATION_ORDER");
    let backwards_text = second
        .to_canonical()
        .replace("previous = 1", "previous = 3");
    assert_eq!(
        Generation::parse_canonical(backwards_text.as_bytes())
            .unwrap_err()
            .code(),
        "PKG_GENERATION_ORDER"
    );
    assert_eq!(
        Generation::new(Profile::User, 0, None, vec![])
            .unwrap_err()
            .code(),
        "PKG_INVALID_VALUE"
    );
    let half_link = second.to_canonical().replace("previous = 1\n", "");
    assert_eq!(
        Generation::parse_canonical(half_link.as_bytes())
            .unwrap_err()
            .code(),
        "PKG_MISSING_KEY"
    );
}

#[test]
fn generation_is_checked_against_manifests() {
    let mut codex = authoring();
    codex.tree = Some(tree_digest_ff());
    let codex_id = codex.package_id().unwrap();
    let mut other = codex.clone();
    other.name = "codex-fork".to_string();
    let other_id = other.package_id().unwrap();
    let entry = |m: &Manifest, id| GenerationPackage {
        name: m.name.clone(),
        version: m.version.clone(),
        kind: m.kind,
        id,
    };
    let lookup = |id: &Sha256Digest| {
        if *id == codex_id {
            Some(&codex)
        } else if *id == other_id {
            Some(&other)
        } else {
            None
        }
    };
    let single = Generation::new(Profile::User, 1, None, vec![entry(&codex, codex_id)]).unwrap();
    single.check_manifests(lookup).unwrap();
    // 2 つのパッケージが同じコマンドを持つ。
    let both = Generation::new(
        Profile::User,
        1,
        None,
        vec![entry(&codex, codex_id), entry(&other, other_id)],
    )
    .unwrap();
    assert_eq!(
        both.check_manifests(lookup).unwrap_err().code(),
        "PKG_DUPLICATE"
    );
    // 世代の写しが説明書きと違う。
    let mut wrong = entry(&codex, codex_id);
    wrong.version = "9.9".to_string();
    let mismatch = Generation::new(Profile::User, 1, None, vec![wrong]).unwrap();
    assert_eq!(
        mismatch.check_manifests(lookup).unwrap_err().code(),
        "PKG_GENERATION_PACKAGE_MISMATCH"
    );
    let unknown = Generation::new(
        Profile::User,
        1,
        None,
        vec![package("ghost", PackageKind::Elf, b"ghost")],
    )
    .unwrap();
    assert_eq!(
        unknown.check_manifests(lookup).unwrap_err().code(),
        "PKG_GENERATION_UNKNOWN_PACKAGE"
    );
}

#[test]
fn service_table_round_trips_changes_the_id_and_follows_its_rules() {
    let tree = Tree::new(vec![
        dir("bin"),
        file("bin/counter.py", b"#!/usr/bin/python3.11\n", true),
    ])
    .unwrap();
    let mut server = Manifest::parse_authoring(SERVICE).unwrap();
    server.tree = Some(tree.digest());
    server.validate_with_tree(&tree).unwrap();
    assert!(server.requires_signature());
    let service = server.service.clone().unwrap();
    assert_eq!(
        (
            service.healthy_checkpoints,
            service.trial_secs,
            service.progress_secs,
            service.one_way
        ),
        (2, 20, 20, false)
    );
    let canonical = server.to_canonical().unwrap();
    same_as_reference_toml(&canonical);
    assert!(canonical.contains(
        "[service]\nprotocol = \"kagiroi.service.v1\"\nhealthy_checkpoints = 2\ntrial_secs = 20\nprogress_secs = 20\n\n[[entry]]\n"
    ));
    assert_eq!(
        Manifest::parse_canonical(canonical.as_bytes()).unwrap(),
        server
    );
    // どの値も ID に入る。片道の印は書いたときだけ出る。
    let changes: [fn(&mut crate::service::Service); 4] = [
        |s| s.healthy_checkpoints = 3,
        |s| s.trial_secs = 21,
        |s| s.progress_secs = 5,
        |s| s.one_way = true,
    ];
    for change in changes {
        let mut other = server.clone();
        change(other.service.as_mut().unwrap());
        assert_ne!(other.package_id().unwrap(), server.package_id().unwrap());
        let text = other.to_canonical().unwrap();
        assert_eq!(Manifest::parse_canonical(text.as_bytes()).unwrap(), other);
    }
    let one_way = Manifest::parse_authoring(&format!("{SERVICE}one_way = true\n")).unwrap();
    assert!(one_way.service.unwrap().one_way);

    // elf も [service] があれば live-swap にできる（署名は要らない）。
    let elf = SERVICE.replace("kind = \"server\"", "kind = \"elf\"");
    let elf = Manifest::parse_authoring(&elf).unwrap();
    assert!(!elf.requires_signature());

    let without = SERVICE.split("\n[service]").next().unwrap().to_string();
    for (text, code) in [
        // runtime=linux の server と、live-swap の elf は [service] が要る。
        (without.clone(), "PKG_CONFLICT"),
        (
            without.replace("kind = \"server\"", "kind = \"elf\""),
            "PKG_CONFLICT",
        ),
        // [service] は linux・live-swap・prefix の server か elf だけ。
        (
            SERVICE.replace("apply = \"live-swap\"", "apply = \"next-launch\""),
            "PKG_CONFLICT",
        ),
        (
            SERVICE.replace("runtime = \"linux\"", "runtime = \"native\""),
            "PKG_CONFLICT",
        ),
        (
            SERVICE.replace("layout = \"prefix\"", "layout = \"fhs\""),
            "PKG_CONFLICT",
        ),
        (
            SERVICE
                .replace("kind = \"server\"", "kind = \"kex\"")
                .replace("runtime = \"linux\"", "runtime = \"native\""),
            "PKG_CONFLICT",
        ),
        // 入口は 1 つで、command・app・icon は書かない。
        (
            SERVICE.replace(
                "path = \"bin/counter.py\"",
                "path = \"bin/counter.py\"\ncommand = \"live-swap-counter\"",
            ),
            "PKG_CONFLICT",
        ),
        (
            SERVICE
                .replace("kind = \"server\"", "kind = \"elf\"")
                .replace(
                    "path = \"bin/counter.py\"",
                    "path = \"bin/counter.py\"\n\n[[entry]]\npath = \"bin/other\"",
                ),
            "PKG_CONFLICT",
        ),
        // 値の決まり。
        (
            SERVICE.replace("kagiroi.service.v1", "kagiroi.service.v2"),
            "PKG_INVALID_VALUE",
        ),
        (
            SERVICE.replace("healthy_checkpoints = 2", "healthy_checkpoints = 0"),
            "PKG_INVALID_VALUE",
        ),
        (
            SERVICE.replace("trial_secs = 20", "trial_secs = 3601"),
            "PKG_INVALID_VALUE",
        ),
        (
            SERVICE.replace("progress_secs = 20\n", ""),
            "PKG_MISSING_KEY",
        ),
        (format!("{SERVICE}restart = true\n"), "PKG_UNKNOWN_KEY"),
        // 監督が手放させられるのはファイルだけなので、ほかの権限は書けない。
        (
            format!("{SERVICE}\n[caps]\ndisplay = true\n"),
            "PKG_CONFLICT",
        ),
        (
            format!("{SERVICE}\n[caps]\nfs = [\"tmp:rw\"]\nnet = [\"example.com:443\"]\n"),
            "PKG_CONFLICT",
        ),
        // 監督の下で動かない server のファイルは、だれも制限しない。
        (
            format!("{SERVER}\n[caps]\nfs = [\"tmp:rw\"]\n"),
            "PKG_CONFLICT",
        ),
    ] {
        let err = Manifest::parse_authoring(&text).unwrap_err();
        assert_eq!(err.code(), code, "{err}\n{text}");
    }
    let limited = format!("{SERVICE}\n[caps]\nfs = [\"tmp:rw\", \"home:ro\"]\n");
    let limited = Manifest::parse_authoring(&limited).unwrap();
    assert_eq!(crate::reach::text(&limited.caps.fs), "home:ro,tmp:rw");
    // native の server は今までどおり [service] なしで live-swap。
    let native = Manifest::parse_authoring(SERVER).unwrap();
    assert!(native.service.is_none());
}

#[test]
fn supervisor_table_round_trips_and_follows_its_rules() {
    let tree = Tree::new(vec![
        dir("bin"),
        file("bin/kagiroi-live-swap", b"#!/usr/bin/python3.11\n", true),
    ])
    .unwrap();
    let mut supervisor = Manifest::parse_authoring(SUPERVISOR).unwrap();
    supervisor.tree = Some(tree.digest());
    supervisor.validate_with_tree(&tree).unwrap();
    assert!(supervisor.requires_signature());
    assert_eq!(supervisor.supervisor.as_ref().unwrap().healthy_secs, 10);
    assert!(supervisor.service.is_none());
    let canonical = supervisor.to_canonical().unwrap();
    same_as_reference_toml(&canonical);
    assert!(canonical.ends_with(
        "[supervisor]\nstate = \"kagiroi.live_swap.supervisor_state.v1\"\nhealthy_secs = 10\n\n[[entry]]\npath = \"bin/kagiroi-live-swap\"\ncommand = \"kagiroi-live-swap\"\n"
    ) || canonical.contains("[supervisor]\nstate = \"kagiroi.live_swap.supervisor_state.v1\"\nhealthy_secs = 10\n"));
    assert_eq!(
        Manifest::parse_canonical(canonical.as_bytes()).unwrap(),
        supervisor
    );
    let mut slower = supervisor.clone();
    slower.supervisor.as_mut().unwrap().healthy_secs = 11;
    assert_ne!(
        slower.package_id().unwrap(),
        supervisor.package_id().unwrap()
    );
    let service_table = "\n[service]\nprotocol = \"kagiroi.service.v1\"\nhealthy_checkpoints = 2\ntrial_secs = 20\nprogress_secs = 20\n";
    for (text, code) in [
        // 監督の下のサービスと監督そのものは一緒に書かない。
        (format!("{SUPERVISOR}{service_table}"), "PKG_CONFLICT"),
        // server・linux・live-swap・prefix だけ。
        (
            SUPERVISOR.replace("kind = \"server\"", "kind = \"elf\""),
            "PKG_CONFLICT",
        ),
        (
            SUPERVISOR.replace("apply = \"live-swap\"", "apply = \"reboot\""),
            "PKG_CONFLICT",
        ),
        // 入口は 1 つ、app・icon は書かない。
        (
            SUPERVISOR.replace(
                "command = \"kagiroi-live-swap\"",
                "command = \"kagiroi-live-swap\"\napp = \"Swap\"",
            ),
            "PKG_CONFLICT",
        ),
        (
            SUPERVISOR.replace(
                "command = \"kagiroi-live-swap\"",
                "command = \"kagiroi-live-swap\"\n\n[[entry]]\npath = \"bin/other\"",
            ),
            "PKG_CONFLICT",
        ),
        // 値の決まり。
        (
            SUPERVISOR.replace("supervisor_state.v1", "supervisor_state.v2"),
            "PKG_INVALID_VALUE",
        ),
        (
            SUPERVISOR.replace("healthy_secs = 10", "healthy_secs = 0"),
            "PKG_INVALID_VALUE",
        ),
        (
            SUPERVISOR.replace("healthy_secs = 10\n", ""),
            "PKG_MISSING_KEY",
        ),
        // [supervisor] を外すと、runtime=linux の server に command があり、宣言も無い。
        (
            SUPERVISOR
                .split("\n[supervisor]")
                .next()
                .unwrap()
                .to_string(),
            "PKG_CONFLICT",
        ),
        // [service] の host は今は入れない（12.18 節）。
        (format!("{SERVICE}host = [\"--host\"]\n"), "PKG_UNKNOWN_KEY"),
    ] {
        let err = Manifest::parse_authoring(&text).unwrap_err();
        assert_eq!(err.code(), code, "{err}\n{text}");
    }
}

#[test]
fn subset_rejects_valid_toml_it_does_not_use() {
    for text in [
        "a.b = 1\n",
        "\"quoted\" = 1\n",
        "a = { b = 1 }\n",
        "a = \"\"\"x\"\"\"\n",
        "a = '''x'''\n",
        "a = 1.5\n",
        "a = -1\n",
        "a = 1_000\n",
        "a = 0x10\n",
        "a = 1979-05-27\n",
        "a = [[1], [2]]\n",
        "a = inf\n",
        "[a.b]\n",
    ] {
        ::toml::from_str::<::toml::Value>(text).expect("valid reference toml");
        let err = subset::parse(text).unwrap_err();
        assert_eq!(err.code(), "PKG_TOML_UNSUPPORTED", "{text}: {err}");
    }
}

#[test]
fn generation_rejects_duplicates_and_wrong_profiles() {
    let dup_name = Generation::new(
        Profile::User,
        1,
        None,
        vec![
            package("codex", PackageKind::Elf, b"a"),
            package("codex", PackageKind::Elf, b"b"),
        ],
    );
    assert_eq!(dup_name.unwrap_err().code(), "PKG_DUPLICATE");
    let dup_id = Generation::new(
        Profile::User,
        1,
        None,
        vec![
            package("a", PackageKind::Elf, b"same"),
            package("b", PackageKind::Elf, b"same"),
        ],
    );
    assert_eq!(dup_id.unwrap_err().code(), "PKG_DUPLICATE");
    let server_in_user = Generation::new(
        Profile::User,
        1,
        None,
        vec![package("displayos", PackageKind::Server, b"d")],
    );
    assert_eq!(
        server_in_user.unwrap_err().code(),
        "PKG_GENERATION_PROFILE_KIND"
    );
    Generation::new(
        Profile::System,
        1,
        None,
        vec![package("displayos", PackageKind::Server, b"d")],
    )
    .unwrap();
    // 名前の順でない記録は正規でない。
    let ordered = Generation::new(
        Profile::User,
        1,
        None,
        vec![
            package("a", PackageKind::Elf, b"a"),
            package("b", PackageKind::Elf, b"b"),
        ],
    )
    .unwrap()
    .to_canonical();
    let (head, rest) = ordered.split_once("\n[[package]]\n").unwrap();
    let (a, b) = rest.split_once("\n[[package]]\n").unwrap();
    let swapped = format!("{head}\n[[package]]\n{b}\n[[package]]\n{a}");
    assert_eq!(
        Generation::parse_canonical(swapped.as_bytes())
            .unwrap_err()
            .code(),
        "PKG_NON_CANONICAL"
    );
}

/// 監督（swapd）の下で動かしたまま入れ替える見本のサービス（live-swap の counter と同じ形）。
const SERVICE: &str = r#"format = "kagiroi-package-v1"
name = "live-swap-counter"
version = "1.0.0"
kind = "server"
arch = "aarch64"
runtime = "linux"
apply = "live-swap"
layout = "prefix"

[source]
type = "local-dev"

[[entry]]
path = "bin/counter.py"

[service]
protocol = "kagiroi.service.v1"
healthy_checkpoints = 2
trial_secs = 20
progress_secs = 20
"#;

const SERVER: &str = r#"format = "kagiroi-package-v1"
name = "displayos"
version = "0.0.4-dev"
kind = "server"
arch = "aarch64"
runtime = "native"
apply = "live-swap"

[source]
type = "local-dev"
revision = "fb07cc839d03b181179155834f5d3695794b79c3"

[[entry]]
path = "displayos.kex"
"#;

/// 監督そのものの新しい版（live-swap の bundle.py の見本と同じ形）。
const SUPERVISOR: &str = r#"format = "kagiroi-package-v1"
name = "kagiroi-live-swap"
version = "0.2.0"
kind = "server"
arch = "aarch64"
runtime = "linux"
apply = "live-swap"
layout = "prefix"

[source]
type = "local-dev"

[[entry]]
path = "bin/kagiroi-live-swap"
command = "kagiroi-live-swap"

[supervisor]
state = "kagiroi.live_swap.supervisor_state.v1"
healthy_secs = 10
"#;

#[test]
fn system_packages_follow_their_own_rules() {
    let server = Manifest::parse_authoring(SERVER).unwrap();
    assert!(server.kind.is_system());
    for (text, code) in [
        (
            format!("{SERVER}\n[caps]\ndisplay = true\n"),
            "PKG_CONFLICT",
        ),
        (
            format!("{SERVER}\n[[entry]]\npath = \"other.kex\"\n"),
            "PKG_CONFLICT",
        ),
        (
            SERVER.replace(
                "path = \"displayos.kex\"",
                "path = \"displayos.kex\"\ncommand = \"d\"",
            ),
            "PKG_CONFLICT",
        ),
        (
            SERVER.replace("apply = \"live-swap\"", "apply = \"next-launch\""),
            "PKG_CONFLICT",
        ),
        (
            SERVER
                .replace("kind = \"server\"", "kind = \"kernel\"")
                .replace("apply = \"live-swap\"", "apply = \"next-launch\""),
            "PKG_CONFLICT",
        ),
        (
            SERVER.replace("kind = \"server\"", "kind = \"libos\""),
            "PKG_CONFLICT",
        ),
        (
            SERVER.replace("runtime = \"native\"", "runtime = \"linux\""),
            "PKG_CONFLICT",
        ),
    ] {
        let err = Manifest::parse_authoring(&text).unwrap_err();
        assert_eq!(err.code(), code, "{err}\n{text}");
    }
    let libos = SERVER
        .replace("kind = \"server\"", "kind = \"libos\"")
        .replace(
            "apply = \"live-swap\"",
            "apply = \"live-swap\"\nprovides = \"linux\"",
        );
    Manifest::parse_authoring(&libos).unwrap();
    let kernel = SERVER.replace("kind = \"server\"", "kind = \"kernel\"");
    Manifest::parse_authoring(&kernel).unwrap();
    let kernel = kernel.replace("apply = \"live-swap\"", "apply = \"reboot\"");
    Manifest::parse_authoring(&kernel).unwrap();
}
