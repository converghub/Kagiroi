//! Host tests of `pkg` (`src/shell/pkg.rs`): the copy of the package store
//! that `kagiroi-pkg rootfs compose` writes into the image, read the way
//! the guest reads it (whole files by path), written here with the same
//! format code the host tool uses.

extern crate alloc;

#[path = "../src/shell/pkg.rs"]
mod pkg;

/// The plain types the updates view shows.
#[path = "../src/ui/shell/update_board.rs"]
#[allow(dead_code)] // what the view alone uses
mod update_board;
#[path = "../src/ui/shell/update_picture.rs"]
#[allow(dead_code)] // as above
mod update_picture;

mod ui {
    pub mod shell {
        pub use crate::update_board::*;
        pub use crate::update_picture::*;
    }
}

#[path = "../src/log/serial.rs"]
mod serial;

#[test]
fn a_package_record_including_its_newline_is_one_serial_write() {
    let mut sent = Vec::new();
    for length in [
        0,
        1,
        255,
        256,
        300,
        abi::log::STDOUT_RING_MAX_RECORD_PAYLOAD_BYTES_V2,
    ] {
        let text = "x".repeat(length);
        serial::with_package_record(&text, |bytes| sent.push(bytes.to_vec()));
        assert_eq!(
            sent.pop().unwrap(),
            format!("[PKG][OUTPUT] {text}\n").as_bytes()
        );
    }
    serial::with_package_record("a\0b\r\n", |bytes| {
        assert_eq!(bytes, b"[PKG][OUTPUT] a?b\n")
    });
    serial::package_record("done");
    serial::print(format_args!("done"), true);
}

use kagiroi_pkg_format::{
    Generation, GenerationPackage, GenerationPointer, Manifest, PackageKind, Profile, Sha256Digest,
    Signature, SignedKind, Tree, TreeEntry, TreeEntryKind,
};
use pkg::{FORMS, Io, Refusal, STORE, run};
use std::collections::BTreeMap;

struct Copy {
    files: BTreeMap<String, Vec<u8>>,
}

impl Copy {
    fn put(&mut self, rel: &str, bytes: Vec<u8>) {
        self.files.insert(format!("{STORE}/{rel}"), bytes);
    }

    fn run(&self, line: &str) -> (Result<(), Refusal>, String) {
        let words: Vec<Vec<char>> = line.split(' ').map(|w| w.chars().collect()).collect();
        let tokens: Vec<&[char]> = words.iter().map(Vec::as_slice).collect();
        let mut out = String::new();
        let files = &self.files;
        let result = run(
            &tokens,
            &mut Io {
                read: &mut |path: &str| files.get(path).cloned(),
                disk: None,
                now_ms: &mut || 0,
                write: &mut |text: &str| out.push_str(text),
            },
        );
        (result, out)
    }
}

fn hello_tree() -> Tree {
    let elf = b"\x7fELF-hello".to_vec();
    Tree::new(vec![
        TreeEntry {
            path: "bin".into(),
            kind: TreeEntryKind::Directory,
        },
        TreeEntry {
            path: "bin/hello".into(),
            kind: TreeEntryKind::File {
                size: elf.len() as u64,
                sha256: Sha256Digest::of(&elf),
                executable: true,
            },
        },
    ])
    .unwrap()
}

fn manifest(text: &str, tree: &Tree) -> (Manifest, Vec<u8>, Sha256Digest) {
    let mut manifest = Manifest::parse_authoring(text).unwrap();
    manifest.tree = Some(tree.digest());
    let bytes = manifest.to_canonical().unwrap().into_bytes();
    let id = Sha256Digest::of(&bytes);
    (manifest, bytes, id)
}

const HELLO: &str = "format = \"kagiroi-package-v1\"\nname = \"hello\"\nversion = \"1.0\"\nkind = \"elf\"\n\
arch = \"aarch64\"\nruntime = \"linux\"\napply = \"next-launch\"\n\n[source]\ntype = \"local-dev\"\n\n\
[caps]\nnet = [\"api.example.com:443\"]\n\n[[entry]]\npath = \"bin/hello\"\ncommand = \"hello\"\n";

const SANDBOX: &str = "format = \"kagiroi-package-v1\"\nname = \"sandbox\"\nversion = \"2.0\"\nkind = \"elf\"\n\
arch = \"aarch64\"\nruntime = \"linux\"\napply = \"next-launch\"\nlayout = \"fhs\"\n\n[source]\ntype = \"local-dev\"\n\n\
[caps]\nsetuid = [\"bin/hello\"]\n";

/// A copy with `hello` (prefix, on the store disk) in user and, if given,
/// `sandbox` (fhs, setuid) in system with the signature bytes given.
fn copy(sandbox_signature: Option<Vec<u8>>) -> Copy {
    let mut copy = Copy {
        files: BTreeMap::new(),
    };
    let tree = hello_tree();
    copy.put(
        &format!("trees/{}", tree.digest().to_store_name()),
        tree.encode(),
    );
    let (hello, hello_bytes, hello_id) = manifest(HELLO, &tree);
    copy.put(
        &format!("packages/{}/manifest.toml", hello_id.to_store_name()),
        hello_bytes,
    );
    let mut system_packages = Vec::new();
    if let Some(signature) = sandbox_signature {
        let (sandbox, bytes, id) = manifest(SANDBOX, &tree);
        copy.put(
            &format!("packages/{}/manifest.toml", id.to_store_name()),
            bytes,
        );
        if !signature.is_empty() {
            copy.put(
                &format!("packages/{}/signature.toml", id.to_store_name()),
                signature,
            );
        }
        system_packages.push(GenerationPackage {
            name: sandbox.name.clone(),
            version: sandbox.version.clone(),
            kind: PackageKind::Elf,
            id,
        });
    }
    for (profile, packages) in [
        (Profile::System, system_packages),
        (
            Profile::User,
            vec![GenerationPackage {
                name: hello.name.clone(),
                version: hello.version.clone(),
                kind: PackageKind::Elf,
                id: hello_id,
            }],
        ),
    ] {
        let generation = Generation::new(profile, 3, None, packages).unwrap();
        let text = generation.to_canonical();
        let id = Sha256Digest::of(text.as_bytes());
        let name = profile.as_str();
        copy.put(
            &format!("profiles/{name}/generations/3.toml"),
            text.into_bytes(),
        );
        copy.put(
            &format!("profiles/{name}/current"),
            GenerationPointer {
                profile,
                number: 3,
                id,
            }
            .to_canonical()
            .into_bytes(),
        );
    }
    copy.put(
        "placement.toml",
        b"format = \"kagiroi-pkg-placement-v1\"\nprefix_placement = \"store-disk\"\n".to_vec(),
    );
    copy
}

#[test]
fn list_gens_and_show_read_the_composed_generation() {
    let copy = copy(None);
    let (result, out) = copy.run("pkg list");
    assert_eq!(result, Ok(()));
    assert!(out.contains("system 世代 3"), "{out}");
    assert!(out.contains("user 世代 3"), "{out}");
    assert!(
        out.contains("hello")
            && out.contains(
                "/opt/kagiroi/pkg/hello（置き場のディスクにあり、このゲストには無いので使えない）"
            ),
        "{out}"
    );
    assert!(out.contains("システムの中の写しから読んだ"), "{out}");
    // `pkg` alone lists.
    assert_eq!(copy.run("pkg").1, out);
    let (result, out) = copy.run("pkg gens");
    assert_eq!(result, Ok(()));
    assert!(out.contains("前の世代なし"), "{out}");
    let (result, out) = copy.run("pkg show hello");
    assert_eq!(result, Ok(()));
    assert!(out.contains("コマンド hello → bin/hello"), "{out}");
    assert!(out.contains("接続 api.example.com:443"), "{out}");
    assert!(out.contains("ファイル 1"), "{out}");
    assert!(out.contains("署名 なし"), "{out}");
    assert!(matches!(
        copy.run("pkg show nothing").0,
        Err(Refusal::Coded {
            code: "PKG_GUEST_NOT_IN_GENERATION",
            ..
        })
    ));
    // The connections a package asks for are shown with the fact that they are not enforced yet.
    assert!(out.contains(pkg::NET_NOT_ENFORCED), "{out}");
    // Machine-readable: one line of JSON with its schema.
    let (result, out) = copy.run("pkg list --json");
    assert_eq!(result, Ok(()));
    assert_eq!(out.lines().count(), 1, "{out}");
    assert!(
        out.starts_with("{\"schema\":\"kagiroi.pkg.list.v1\",\"source\":\"rootfs-copy\""),
        "{out}"
    );
    assert!(out.contains("\"placement\":\"store-disk-absent\""), "{out}");
    let (_, out) = copy.run("pkg show hello --json");
    assert!(
        out.contains("\"net\":[\"api.example.com:443\"],\"net_enforced\":false"),
        "{out}"
    );
    assert!(
        copy.run("pkg nosuch")
            .0
            .unwrap_err()
            .json()
            .contains("\"code\":\"PKG_GUEST_USAGE\"")
    );
    let words: Vec<Vec<char>> = "pkg list --json"
        .split(' ')
        .map(|w| w.chars().collect())
        .collect();
    let tokens: Vec<&[char]> = words.iter().map(Vec::as_slice).collect();
    assert!(pkg::wants_json(&tokens));
    assert!(!pkg::wants_json(&tokens[..2]));
    let refusal = copy.run("pkg show nothing").0.unwrap_err();
    assert!(
        refusal.message().contains("pkg install"),
        "{}",
        refusal.message()
    );
    // Changes need the store disk.
    assert!(matches!(
        copy.run("pkg switch user 1").0,
        Err(Refusal::Coded {
            code: "PKG_GUEST_NO_STORE_DISK",
            ..
        })
    ));
    assert_eq!(copy.run("pkg nosuch").0, Err(Refusal::Misused));
    assert!(FORMS.contains("verify") && FORMS.contains("show"));
    assert_eq!(copy.run("pkg show").0, Err(Refusal::Misused));
}

#[test]
fn verify_proves_identities_trees_and_the_signatures_it_needs() {
    let (result, out) = copy(None).run("pkg verify");
    assert_eq!(result, Ok(()));
    assert!(out.contains("パッケージ 1（署名 0）"), "{out}");

    // A setuid package needs a signature, with a trusted key.
    let (result, _) = copy(Some(Vec::new())).run("pkg verify");
    assert!(
        matches!(&result, Err(Refusal::Failed(why)) if why.contains("要る署名が無い")),
        "{result:?}"
    );
    let tree = hello_tree();
    let (_, _, id) = manifest(SANDBOX, &tree);
    let trusted = Signature::sign(SignedKind::Package, id, &DEV_SEED);
    assert_eq!(trusted.public_key, kagiroi_pkg_format::DEV_PUBLIC_KEY);
    let (result, out) = copy(Some(trusted.to_canonical().into_bytes())).run("pkg verify");
    assert_eq!(result, Ok(()), "{out}");
    assert!(out.contains("署名 1"), "{out}");
    assert!(
        out.contains("署名 1 のうち 1 は開発用の公開鍵") && out.contains("作った人の証明ではない"),
        "{out}"
    );
    let (_, out) = copy(Some(trusted.to_canonical().into_bytes())).run("pkg verify --json");
    assert!(
        out.contains("\"signed\":1,\"development_signed\":1"),
        "{out}"
    );
    let (_, out) = copy(Some(trusted.to_canonical().into_bytes())).run("pkg show sandbox");
    assert!(out.contains("署名 開発用の公開鍵"), "{out}");
    let foreign = Signature::sign(SignedKind::Package, id, &[7u8; 32])
        .to_canonical()
        .into_bytes();
    let (result, _) = copy(Some(foreign)).run("pkg verify");
    assert!(
        matches!(&result, Err(Refusal::Failed(why)) if why.contains("sandbox の署名")),
        "{result:?}"
    );

    // A manifest that is not the one its identity names.
    let mut tampered = copy(None);
    let key = tampered
        .files
        .keys()
        .find(|k| k.ends_with("manifest.toml"))
        .unwrap()
        .clone();
    tampered.files.get_mut(&key).unwrap().push(b'\n');
    let (result, _) = tampered.run("pkg verify");
    assert!(
        matches!(&result, Err(Refusal::Failed(why)) if why.contains("SHA-256")),
        "{result:?}"
    );
    // A generation the pointer does not name.
    let mut moved = copy(None);
    let key = format!("{STORE}/profiles/user/generations/3.toml");
    moved.files.get_mut(&key).unwrap().push(b'\n');
    assert!(matches!(moved.run("pkg list").0, Err(Refusal::Failed(_))));
    // A copy that lost the record of one profile names what is missing.
    let mut torn = copy(None);
    let key = format!("{STORE}/profiles/system/current");
    assert!(torn.files.remove(&key).is_some());
    let (result, _) = torn.run("pkg list");
    assert!(
        matches!(&result, Err(Refusal::Failed(why)) if why.contains(&key)),
        "{result:?}"
    );
    // No copy at all (an image composed without packages) and no disk with a
    // store: every line that reads the store says so, as `pkg shelf` does.
    let empty = Copy {
        files: BTreeMap::new(),
    };
    for line in [
        "pkg",
        "pkg list",
        "pkg list --json",
        "pkg gens",
        "pkg show sandbox",
        "pkg verify",
        "pkg shelf",
    ] {
        let (result, out) = empty.run(line);
        assert!(
            matches!(
                &result,
                Err(Refusal::Coded {
                    code: "PKG_GUEST_NO_STORE_DISK",
                    ..
                })
            ),
            "{line}: {result:?}"
        );
        assert_eq!(out, "", "{line}");
    }
}

const TOOL: &str = "format = \"kagiroi-package-v1\"\nname = \"tool\"\nversion = \"1.0\"\nkind = \"kex\"\n\
arch = \"aarch64\"\nruntime = \"linux\"\napply = \"next-launch\"\n\n[source]\ntype = \"local-dev\"\n\n\
[caps]\nfs = [\"work:rw\"]\n\n[[entry]]\npath = \"bin/tool.kex\"\ncommand = \"tool\"\n";

/// A copy whose user generation has the `kex` package `tool`, composed into
/// the image (`/usr/local/bin/tool`) unless `placement` says otherwise.
fn kex_copy(image: &[u8], placed: &[u8], placement: &str) -> Copy {
    kex_copy_from(TOOL, image, placed, placement)
}

/// The same copy with `tool` written from `text`.
fn kex_copy_from(text: &str, image: &[u8], placed: &[u8], placement: &str) -> Copy {
    let mut copy = copy(None);
    let tree = Tree::new(vec![
        TreeEntry {
            path: "bin".into(),
            kind: TreeEntryKind::Directory,
        },
        TreeEntry {
            path: "bin/tool.kex".into(),
            kind: TreeEntryKind::File {
                size: image.len() as u64,
                sha256: Sha256Digest::of(image),
                executable: text.contains("\"elf\""),
            },
        },
    ])
    .unwrap();
    copy.put(
        &format!("trees/{}", tree.digest().to_store_name()),
        tree.encode(),
    );
    let (tool, bytes, id) = manifest(text, &tree);
    copy.put(
        &format!("packages/{}/manifest.toml", id.to_store_name()),
        bytes,
    );
    let (hello, _, hello_id) = manifest(HELLO, &hello_tree());
    let generation = Generation::new(
        Profile::User,
        3,
        None,
        vec![
            GenerationPackage {
                name: tool.name.clone(),
                version: tool.version.clone(),
                kind: PackageKind::Kex,
                id,
            },
            GenerationPackage {
                name: hello.name.clone(),
                version: hello.version.clone(),
                kind: PackageKind::Elf,
                id: hello_id,
            },
        ],
    )
    .unwrap();
    let text = generation.to_canonical();
    copy.put(
        "profiles/user/current",
        GenerationPointer {
            profile: Profile::User,
            number: 3,
            id: Sha256Digest::of(text.as_bytes()),
        }
        .to_canonical()
        .into_bytes(),
    );
    copy.put("profiles/user/generations/3.toml", text.into_bytes());
    copy.put(
        "placement.toml",
        format!("prefix_placement = \"{placement}\"\n").into_bytes(),
    );
    copy.files
        .insert("/usr/local/bin/tool".into(), placed.to_vec());
    copy
}

fn launch_line(copy: &Copy, line: &str) -> Result<pkg::Launch, Refusal> {
    let words: Vec<Vec<char>> = line.split(' ').map(|w| w.chars().collect()).collect();
    let tokens: Vec<&[char]> = words.iter().map(Vec::as_slice).collect();
    let files = &copy.files;
    pkg::launch(
        &tokens,
        &mut Io {
            read: &mut |path: &str| files.get(path).cloned(),
            disk: None,
            now_ms: &mut || 0,
            write: &mut |_: &str| {},
        },
    )
}

#[test]
fn run_reads_the_kex_entry_and_holds_it_to_the_tree() {
    let image = b"KEX-image-bytes".to_vec();
    let copy = kex_copy(&image, &image, "rootfs");
    let launch = launch_line(&copy, "pkg run tool").unwrap();
    assert_eq!(launch.name, "tool");
    assert_eq!(launch.path, "/usr/local/bin/tool");
    assert_eq!(launch.image, image);
    // The way the system starts its own KEX apps: on the Linux libOS.
    assert_eq!(launch.runtime, abi::spawn::RuntimeId::LINUX);
    assert_eq!(launch.entry, abi::spawn::EntryKind::LIBOS);
    // A kex written as runtime=native is not started from the user layer:
    // its Linux calls would not pass and it would stay, holding up the
    // ends of the Linux processes after it.
    let native = kex_copy_from(
        &TOOL.replace("runtime = \"linux\"", "runtime = \"native\""),
        &image,
        &image,
        "rootfs",
    );
    assert!(matches!(
        launch_line(&native, "pkg run tool"),
        Err(Refusal::Coded {
            code: "PKG_GUEST_KEX_NOT_LINUX",
            ..
        })
    ));
    // A file that is not the package's.
    let changed = kex_copy(&image, b"other", "rootfs");
    assert!(matches!(
        launch_line(&changed, "pkg run tool"),
        Err(Refusal::Failed(why)) if why.contains("木と違う")
    ));
    // Kept on the store disk: nothing in this image to start.
    let away = kex_copy(&image, &image, "store-disk");
    assert!(matches!(
        launch_line(&away, "pkg run tool"),
        Err(Refusal::Failed(why)) if why.contains("ディスクの置き場")
    ));
    // Not a kex, not there, not the form.
    assert!(matches!(
        launch_line(&copy, "pkg run hello"),
        Err(Refusal::Failed(why)) if why.contains("kex だけ")
    ));
    // `start`: a kex is launched, an elf command becomes a `run` line.
    let start_line = |copy: &Copy, line: &str| {
        let words: Vec<Vec<char>> = line.split(' ').map(|w| w.chars().collect()).collect();
        let tokens: Vec<&[char]> = words.iter().map(Vec::as_slice).collect();
        let files = &copy.files;
        pkg::start(
            &tokens,
            &mut Io {
                read: &mut |path: &str| files.get(path).cloned(),
                disk: None,
                now_ms: &mut || 0,
                write: &mut |_: &str| {},
            },
        )
    };
    match start_line(&copy, "pkg run tool") {
        Ok(pkg::Start::Kex(launch)) => assert_eq!(launch.name, "tool"),
        _ => panic!("tool should be launched as a kex"),
    }
    match start_line(&copy, "pkg run hello -v x") {
        Ok(pkg::Start::Run { said, line }) => {
            // It asked for no files: it reaches none but the system's.
            assert!(said.starts_with("hello "), "{said}");
            assert!(said.ends_with("どのファイルにも触れない"), "{said}");
            assert_eq!(line, "run --only none hello -v x");
        }
        _ => panic!("hello should start through run"),
    }
    match start_line(&copy, "pkg run --allow tmp:rw,home:ro hello") {
        Ok(pkg::Start::Run { said, line }) => {
            assert!(
                said.ends_with("自分のファイル（読むだけ）・一時ファイル（読み書き）"),
                "{said}"
            );
            assert_eq!(line, "run --only home:ro,tmp:rw hello");
        }
        _ => panic!("hello should start with more"),
    }
    for wrong in [
        "pkg run --allow",
        "pkg run --allow home hello",
        "pkg run --allow home:ro",
    ] {
        assert!(
            matches!(start_line(&copy, wrong), Err(Refusal::Misused)),
            "{wrong}"
        );
    }
    // On the store disk, nothing of it is in this image: it starts from the
    // store (`run /opt/kagiroi/pkg/<name>/<entry path>`).
    match start_line(&away, "pkg run hello -v x") {
        Ok(pkg::Start::Run { line, .. }) => {
            assert!(
                line.starts_with("run --only none /opt/kagiroi/pkg/hello/"),
                "{line}"
            );
            assert!(line.ends_with(" -v x"), "{line}");
        }
        _ => panic!("hello should start from the store"),
    }
    assert!(matches!(
        launch_line(&copy, "pkg run nothing"),
        Err(Refusal::Coded {
            code: "PKG_GUEST_NOT_IN_GENERATION",
            ..
        })
    ));
    assert!(matches!(
        launch_line(&copy, "pkg run"),
        Err(Refusal::Misused)
    ));
    // `run` is not one of the reading forms.
    assert_eq!(copy.run("pkg run tool").0, Err(Refusal::Misused));
}

// --- The package store image on the desktop disk -------------------------

use kagiroi_pkg_format::gate::{GateAttestation, GatePurpose, GateResult};
use kagiroi_pkg_format::image::{
    CurrentGeneration, GateRef, GenerationRef, IMAGE_BLOCK_BYTES, ImageIndex, ObjectRef,
    PackageRef, RollbackRef, Superblock,
};
use kagiroi_pkg_format::image_read::{
    ImageWrite, ReadAt, check_index_update_streaming, check_slot_update, classify_write,
};
use kagiroi_pkg_format::{Arch, PreviousGeneration};

const BLOCK: usize = IMAGE_BLOCK_BYTES as usize;
/// The `/home` extent of the test disk: two pages after 8 MiB, so the store
/// region starts at 9 MiB.
const BASE: usize = 9 << 20;

/// The development signing seed (the host tool's `dev_key`; its public key
/// is the format's `DEV_PUBLIC_KEY`, which the guest trusts).
const DEV_SEED: [u8; 32] = [
    0xa1, 0xf1, 0xde, 0x54, 0x1b, 0x8a, 0x1f, 0xd9, 0x5d, 0xd8, 0x65, 0x79, 0xed, 0x78, 0x1d, 0x94,
    0x8d, 0xf8, 0x0d, 0xbe, 0x5d, 0x02, 0x5e, 0xfb, 0xcd, 0x78, 0x97, 0xde, 0x71, 0x10, 0x9d, 0x01,
];

/// A store image written with the package format's encoders.
#[derive(Clone)]
struct Image {
    bytes: Vec<u8>,
    objects: Vec<ObjectRef>,
    packages: Vec<PackageRef>,
    generations: Vec<GenerationRef>,
    gates: Vec<GateRef>,
    rollbacks: Vec<RollbackRef>,
}

/// What the host's gate records said about a package (`kagiroi-pkg gate attest`).
struct Gate {
    /// The package the summary names (normally the one it is filed under).
    names: Option<Sha256Digest>,
    vm_compare: GateResult,
    compare_method: Option<&'static str>,
    /// The purpose check of the comparison (`None`: a summary made before it was recorded).
    purpose: Option<GatePurpose>,
    expect: Option<&'static str>,
    records: Vec<String>,
    seed: [u8; 32],
}

impl Gate {
    fn passing() -> Self {
        Self {
            names: None,
            vm_compare: GateResult::Pass,
            compare_method: Some("clone_vm_probe_compare"),
            purpose: Some(GatePurpose::Pass),
            expect: Some("3 乗"),
            records: ["gr-00000000000a", "gr-00000000000b", "gr-00000000000c"]
                .map(String::from)
                .to_vec(),
            seed: DEV_SEED,
        }
    }
}

impl Image {
    fn new() -> Self {
        Self {
            bytes: vec![0u8; 2 * BLOCK],
            objects: Vec::new(),
            packages: Vec::new(),
            generations: Vec::new(),
            gates: Vec::new(),
            rollbacks: Vec::new(),
        }
    }

    /// Files the signed gate summary for `package` (the index's gate table).
    fn gate(&mut self, package: Sha256Digest, gate: Gate) {
        let attestation = GateAttestation {
            package: gate.names.unwrap_or(package),
            name: "tool".into(),
            delivered: GateResult::Pass,
            host_check: GateResult::Pass,
            vm_compare: gate.vm_compare,
            compare_method: gate.compare_method.map(str::to_string),
            host_check_key: Some("package_id".into()),
            compare_key: Some("package_id".into()),
            purpose: gate.purpose,
            expect: gate.expect.map(str::to_string),
            records: gate.records,
            records_sha256: Sha256Digest::of(b"the record lines"),
        };
        let id = self.put(attestation.to_canonical().as_bytes());
        let signature = Signature::sign(SignedKind::Gate, id, &gate.seed);
        let signature = self.put(signature.to_canonical().as_bytes());
        self.gates.push(GateRef {
            package,
            gate: id,
            signature,
        });
    }

    fn put(&mut self, data: &[u8]) -> Sha256Digest {
        let sha = Sha256Digest::of(data);
        if data.is_empty() || self.objects.iter().any(|o| o.sha256 == sha) {
            return sha;
        }
        let offset = self.bytes.len() as u64;
        self.bytes.extend_from_slice(data);
        self.bytes
            .resize(self.bytes.len().div_ceil(BLOCK) * BLOCK, 0);
        self.objects.push(ObjectRef {
            sha256: sha,
            offset,
            length: data.len() as u64,
        });
        sha
    }

    /// A `kex` package `tool` at `version` with entry `bin/tool.kex`.
    fn tool(&mut self, version: &str, image: &[u8]) -> (Sha256Digest, Manifest) {
        self.tool_from(
            &TOOL.replace("version = \"1.0\"", &format!("version = \"{version}\"")),
            image,
        )
    }

    /// The same package written from `text`, with a picture when it names one.
    fn tool_from(&mut self, text: &str, image: &[u8]) -> (Sha256Digest, Manifest) {
        let mut files = vec![
            TreeEntry {
                path: "bin".into(),
                kind: TreeEntryKind::Directory,
            },
            TreeEntry {
                path: "bin/tool.kex".into(),
                kind: TreeEntryKind::File {
                    size: image.len() as u64,
                    sha256: Sha256Digest::of(image),
                    executable: text.contains("\"elf\""),
                },
            },
        ];
        if text.contains("icon = \"share/icon.png\"") {
            files.push(TreeEntry {
                path: "share".into(),
                kind: TreeEntryKind::Directory,
            });
            files.push(TreeEntry {
                path: "share/icon.png".into(),
                kind: TreeEntryKind::File {
                    size: ICON.len() as u64,
                    sha256: Sha256Digest::of(ICON),
                    executable: false,
                },
            });
            self.put(ICON);
        }
        let tree = Tree::new(files).unwrap();
        let (manifest, bytes, id) = manifest(text, &tree);
        self.put(image);
        self.put(&tree.encode());
        self.put(&bytes);
        self.packages.push(PackageRef {
            id,
            tree: tree.digest(),
            signature: None,
        });
        (id, manifest)
    }

    /// A package the supervisor runs, whose program is `bin/<name>.py`: the
    /// supervisor itself and `net` are parts of the system, others a user's.
    fn server(&mut self, name: &str, version: &str) -> GenerationPackage {
        let program = format!("print('{name} {version}')\n");
        let system = matches!(name, "kagiroi-live-swap" | "net");
        let kind = if system {
            PackageKind::Server
        } else {
            PackageKind::Elf
        };
        let contract = if name == "kagiroi-live-swap" {
            "[supervisor]\nstate = \"kagiroi.live_swap.supervisor_state.v1\"\nhealthy_secs = 10\n"
        } else {
            "[service]\nprotocol = \"kagiroi.service.v1\"\nhealthy_checkpoints = 2\ntrial_secs = 20\nprogress_secs = 20\n"
        };
        let text = format!(
            "format = \"kagiroi-package-v1\"\nname = \"{name}\"\nversion = \"{version}\"\nkind = \"{}\"\narch = \"aarch64\"\nruntime = \"linux\"\napply = \"live-swap\"\nlayout = \"prefix\"\n\n[source]\ntype = \"local-dev\"\n\n[[entry]]\npath = \"bin/{name}.py\"\n\n{contract}",
            kind.as_str()
        );
        let tree = Tree::new(vec![
            TreeEntry {
                path: "bin".into(),
                kind: TreeEntryKind::Directory,
            },
            TreeEntry {
                path: format!("bin/{name}.py"),
                kind: TreeEntryKind::File {
                    size: program.len() as u64,
                    sha256: Sha256Digest::of(program.as_bytes()),
                    executable: true,
                },
            },
        ])
        .unwrap();
        let (manifest, bytes, id) = manifest(&text, &tree);
        self.put(program.as_bytes());
        self.put(&tree.encode());
        self.put(&bytes);
        // Signed with the development key, as the host tool does by default.
        let signature = Signature::sign(SignedKind::Package, id, &DEV_SEED);
        let signature = self.put(signature.to_canonical().as_bytes());
        if !self.packages.iter().any(|p| p.id == id) {
            self.packages.push(PackageRef {
                id,
                tree: tree.digest(),
                signature: Some(signature),
            });
        }
        GenerationPackage {
            name: manifest.name,
            version: manifest.version,
            kind,
            id,
        }
    }

    /// Code for the desktop itself or the Kernel (`kagiroi_pkg_tool`, `live_core`).
    fn core(&mut self, part: Part, version: &str, code: &[u8]) -> GenerationPackage {
        let (name, file) = (part.package(), part.file());
        let kind = match part {
            Part::Desktop => PackageKind::Libos,
            Part::Kernel => PackageKind::Kernel,
        };
        let kind_text = match part {
            Part::Desktop => "libos\"\nprovides = \"native",
            Part::Kernel => "kernel",
        };
        let text = format!(
            "format = \"kagiroi-package-v1\"\nname = \"{name}\"\nversion = \"{version}\"\nkind = \"{kind_text}\"\narch = \"aarch64\"\nruntime = \"native\"\napply = \"live-swap\"\nlayout = \"prefix\"\n\n[source]\ntype = \"local-dev\"\n\n[[entry]]\npath = \"{file}\"\n"
        );
        let tree = Tree::new(vec![TreeEntry {
            path: file.into(),
            kind: TreeEntryKind::File {
                size: code.len() as u64,
                sha256: Sha256Digest::of(code),
                executable: false,
            },
        }])
        .unwrap();
        let (manifest, bytes, id) = manifest(&text, &tree);
        self.put(code);
        self.put(&tree.encode());
        self.put(&bytes);
        let signature = Signature::sign(SignedKind::Package, id, &DEV_SEED);
        let signature = self.put(signature.to_canonical().as_bytes());
        if !self.packages.iter().any(|p| p.id == id) {
            self.packages.push(PackageRef {
                id,
                tree: tree.digest(),
                signature: Some(signature),
            });
        }
        GenerationPackage {
            name: manifest.name,
            version: manifest.version,
            kind,
            id,
        }
    }

    fn generation(
        &mut self,
        profile: Profile,
        number: u64,
        previous: Option<&Generation>,
        packages: Vec<GenerationPackage>,
    ) -> Generation {
        let previous = previous.map(|g| PreviousGeneration {
            number: g.number,
            id: g.id(),
        });
        self.generation_after(profile, number, previous, packages)
    }

    fn generation_after(
        &mut self,
        profile: Profile,
        number: u64,
        previous: Option<PreviousGeneration>,
        packages: Vec<GenerationPackage>,
    ) -> Generation {
        let generation = Generation::new(profile, number, previous, packages).unwrap();
        let id = self.put(generation.to_canonical().as_bytes());
        self.generations.push(GenerationRef {
            profile,
            number,
            id,
        });
        generation
    }

    /// Appends the index and returns the superblock naming it.
    fn seal(&mut self, sequence: u64, system: &Generation, user: &Generation) -> Superblock {
        let index = ImageIndex::new(
            self.objects.clone(),
            self.packages.clone(),
            self.generations.clone(),
        )
        .unwrap()
        .with_gates(self.gates.clone())
        .unwrap()
        .with_rollbacks(self.rollbacks.clone())
        .unwrap()
        .encode();
        let index_offset = self.bytes.len() as u64;
        self.bytes.extend_from_slice(&index);
        self.bytes
            .resize(self.bytes.len().div_ceil(BLOCK) * BLOCK, 0);
        Superblock {
            sequence,
            used_blocks: (self.bytes.len() / BLOCK) as u64,
            index_offset,
            index_length: index.len() as u64,
            index_sha256: Sha256Digest::of(&index),
            arch: Arch::Aarch64,
            system: CurrentGeneration {
                number: system.number,
                id: system.id(),
            },
            user: CurrentGeneration {
                number: user.number,
                id: user.id(),
            },
        }
    }
}

/// The desktop disk in memory. Writes into the store region follow
/// StorageOS's writer rules (the package format's, as StorageOS uses them).
struct MemDisk {
    bytes: Vec<u8>,
    reads: usize,
}

struct Region<'a>(&'a [u8]);

impl ReadAt for Region<'_> {
    fn read_exact_at(
        &mut self,
        offset: u64,
        out: &mut [u8],
    ) -> Result<(), kagiroi_pkg_format::image_read::ImageReadError> {
        let start = offset as usize;
        out.copy_from_slice(
            self.0
                .get(start..start + out.len())
                .ok_or(kagiroi_pkg_format::image_read::ImageReadError::Read)?,
        );
        Ok(())
    }
    fn len(&self) -> u64 {
        self.0.len() as u64
    }
}

impl pkg::Disk for MemDisk {
    fn read(&mut self, lba: u64, blocks: u32) -> Option<Vec<u8>> {
        assert!((1..=8).contains(&blocks));
        self.reads += 1;
        let start = lba as usize * 512;
        self.bytes
            .get(start..start + blocks as usize * 512)
            .map(<[u8]>::to_vec)
    }

    fn ends_before(&mut self, lba: u64) -> bool {
        lba as usize * 512 >= self.bytes.len()
    }

    fn write(&mut self, lba: u64, data: &[u8]) -> Result<(), String> {
        let start = lba as usize * 512;
        if start >= BASE {
            let region = &self.bytes[BASE..];
            let block = BLOCK;
            let (slot, current) = kagiroi_pkg_format::image::choose_superblock(
                &region[..block],
                &region[block..2 * block],
            )
            .map_err(|e| e.to_string())?;
            match classify_write(slot, &current, (start - BASE) as u64, data.len() as u64)
                .map_err(|e| e.to_string())?
            {
                ImageWrite::Append => {}
                ImageWrite::Slot(_) => {
                    let next = check_slot_update(&current, data).map_err(|e| e.to_string())?;
                    check_index_update_streaming(&mut Region(region), &current, &next)
                        .map_err(|e| e.to_string())?;
                }
            }
        }
        self.bytes
            .get_mut(start..start + data.len())
            .ok_or("behind the end of the disk")?
            .copy_from_slice(data);
        Ok(())
    }
}

fn home_header() -> [u8; 512] {
    use sha2::Digest as _;
    let mut header = [0u8; 512];
    header[..8].copy_from_slice(b"KGPV0001");
    header[8..12].copy_from_slice(&1u32.to_le_bytes());
    header[12..16].copy_from_slice(&2u32.to_le_bytes());
    let check = sha2::Sha256::digest(&header[..40]);
    header[40..72].copy_from_slice(&check);
    header
}

fn disk_with(image: &[u8]) -> MemDisk {
    let mut bytes = vec![0u8; BASE];
    bytes[8 << 20..(8 << 20) + 512].copy_from_slice(&home_header());
    bytes.extend_from_slice(image);
    bytes.resize(bytes.len() + (1 << 20), 0);
    MemDisk { bytes, reads: 0 }
}

/// A disk whose user profile has `tool` 1.0 (generation 1) and 2.0
/// (generation 2, current), and an empty system generation.
fn store_disk() -> (MemDisk, Image, Generation, Generation) {
    let mut image = Image::new();
    let (one, m1) = image.tool("1.0", b"KEX-one");
    let (two, m2) = image.tool("2.0", b"KEX-two");
    let system = image.generation(Profile::System, 1, None, Vec::new());
    let package = |m: &Manifest, id| GenerationPackage {
        name: m.name.clone(),
        version: m.version.clone(),
        kind: PackageKind::Kex,
        id,
    };
    let first = image.generation(Profile::User, 1, None, vec![package(&m1, one)]);
    let second = image.generation(Profile::User, 2, Some(&first), vec![package(&m2, two)]);
    let superblock = image.seal(1, &system, &second);
    image.bytes[..BLOCK].copy_from_slice(&superblock.encode().unwrap());
    (disk_with(&image.bytes), image, system, second)
}

fn disk_run(disk: &mut MemDisk, line: &str) -> (Result<(), Refusal>, String) {
    let words: Vec<Vec<char>> = line.split(' ').map(|w| w.chars().collect()).collect();
    let tokens: Vec<&[char]> = words.iter().map(Vec::as_slice).collect();
    let mut out = String::new();
    let mut clock = 0u64;
    let result = run(
        &tokens,
        &mut Io {
            read: &mut |_: &str| None,
            disk: Some(disk),
            now_ms: &mut || {
                clock += 5;
                clock
            },
            write: &mut |text: &str| out.push_str(text),
        },
    );
    (result, out)
}

fn field<'a>(json: &'a str, key: &str) -> &'a str {
    let at = json.find(&format!("\"{key}\":")).expect(key) + key.len() + 3;
    let rest = &json[at..];
    let end = rest.find([',', '}']).unwrap();
    rest[..end].trim_matches('"')
}

#[test]
fn the_store_on_the_desktop_disk_is_listed_checked_and_started_from() {
    let (mut disk, _, _, _) = store_disk();
    let (result, out) = disk_run(&mut disk, "pkg list");
    assert_eq!(result, Ok(()));
    assert!(out.contains("user 世代 2"), "{out}");
    assert!(
        out.contains("/opt/kagiroi/pkg/tool（置き場のディスク）"),
        "{out}"
    );
    assert!(out.contains("ディスクの置き場から読んだ"), "{out}");
    let (_, out) = disk_run(&mut disk, "pkg gens --json");
    assert!(
        out.starts_with("{\"schema\":\"kagiroi.pkg.gens.v1\",\"source\":\"disk\""),
        "{out}"
    );
    assert!(out.contains("\"profile\":\"user\",\"number\":1"), "{out}");
    assert!(
        out.contains("\"number\":2,") && out.contains("\"current\":true,\"previous\":1"),
        "{out}"
    );
    let (result, out) = disk_run(&mut disk, "pkg verify --json");
    assert_eq!(result, Ok(()));
    assert_eq!(field(&out, "packages"), "1");
    let (_, out) = disk_run(&mut disk, "pkg status --json");
    assert_eq!(field(&out, "base"), (BASE as u64).to_string());
    assert!(out.contains("\"staged\":null"), "{out}");
    // A file read from the disk in windows, checked, and timed.
    let (result, out) = disk_run(&mut disk, "pkg check tool bin/tool.kex --json");
    assert_eq!(result, Ok(()), "{out}");
    assert_eq!(field(&out, "bytes"), "7");
    assert_eq!(field(&out, "ok"), "true");
    // `pkg run` reads the kex from the disk and holds it to the tree.
    let words: Vec<Vec<char>> = "pkg run tool"
        .split(' ')
        .map(|w| w.chars().collect())
        .collect();
    let tokens: Vec<&[char]> = words.iter().map(Vec::as_slice).collect();
    let launch = pkg::launch(
        &tokens,
        &mut Io {
            read: &mut |_: &str| None,
            disk: Some(&mut disk),
            now_ms: &mut || 0,
            write: &mut |_: &str| {},
        },
    )
    .unwrap();
    assert_eq!(launch.image, b"KEX-two");
    assert!(launch.path.contains("置き場のディスク"), "{}", launch.path);
}

/// An update puts a version on the store disk that the running image does
/// not have: it is started from the disk, not by a name of the image.
#[test]
fn a_program_that_came_by_update_starts_from_the_store_disk() {
    let elf = TOOL.replace("\"kex\"", "\"elf\"");
    let start_as = |typed: &str, text: &str, composed: &Copy| {
        let mut image = Image::new();
        let (id, manifest) = image.tool_from(text, b"#!/bin/sh");
        let system = image.generation(Profile::System, 1, None, Vec::new());
        let package = GenerationPackage {
            name: manifest.name.clone(),
            version: manifest.version.clone(),
            kind: PackageKind::Elf,
            id,
        };
        let user = image.generation(Profile::User, 1, None, vec![package]);
        let superblock = image.seal(1, &system, &user);
        image.bytes[..BLOCK].copy_from_slice(&superblock.encode().unwrap());
        let mut disk = disk_with(&image.bytes);
        let words: Vec<Vec<char>> = typed.split(' ').map(|w| w.chars().collect()).collect();
        let tokens: Vec<&[char]> = words.iter().map(Vec::as_slice).collect();
        match pkg::start(
            &tokens,
            &mut Io {
                read: &mut |path: &str| composed.files.get(path).cloned(),
                disk: Some(&mut disk),
                now_ms: &mut || 0,
                write: &mut |_: &str| {},
            },
        ) {
            Ok(pkg::Start::Run { line, .. }) => Ok(line),
            Ok(pkg::Start::Kex(_)) => panic!("not a kex"),
            Err(why) => Err(why),
        }
    };
    let start = |manifest: &str, composed: &Copy| start_as("pkg run tool x", manifest, composed);
    let from_disk = "run --only work:rw --as tool@1.0 /opt/kagiroi/pkg/tool/bin/tool.kex x";
    let bare = Copy {
        files: BTreeMap::new(),
    };
    let same = kex_copy_from(&elf, b"#!/bin/sh", b"#!/bin/sh", "rootfs");
    let older = kex_copy_from(
        &elf.replace("\"1.0\"", "\"0.9\""),
        b"#!/bin/sh",
        b"#!/bin/sh",
        "rootfs",
    );
    assert_eq!(start(&elf, &bare).unwrap(), from_disk);
    assert_eq!(start(&elf, &older).unwrap(), from_disk);
    assert_eq!(
        start(&elf, &same).unwrap(),
        "run --only work:rw --as tool@1.0 tool x"
    );

    // With the data this version had when it was last used.
    assert_eq!(
        start_as("pkg run --old-data tool x", &elf, &bare).unwrap(),
        from_disk.replace("@1.0 ", "@1.0< ")
    );

    // One with a window leaves the terminal alone.
    let with_window = elf.replace("[caps]\n", "[caps]\ndisplay = true\n");
    assert_ne!(with_window, elf);
    assert_eq!(
        start(&with_window, &bare).unwrap(),
        "run --only work:rw --window --as tool@1.0 /opt/kagiroi/pkg/tool/bin/tool.kex x"
    );

    // Files laid over `/` are not in the running image.
    let laid_over = elf.replace("arch = ", "layout = \"fhs\"\narch = ");
    assert!(matches!(
        start(&laid_over, &older),
        Err(Refusal::Coded {
            code: "PKG_GUEST_NOT_COMPOSED",
            ..
        })
    ));
}

/// A disk that does not answer is not one without a store: the line says so
/// and does not go on with the image's copy, which is older.
#[test]
fn a_disk_that_does_not_answer_is_not_taken_for_an_empty_one() {
    struct Silent;
    impl pkg::Disk for Silent {
        fn read(&mut self, _: u64, _: u32) -> Option<Vec<u8>> {
            None
        }
        fn write(&mut self, _: u64, _: &[u8]) -> Result<(), String> {
            panic!("nothing is written")
        }
    }
    let elf = TOOL.replace("\"kex\"", "\"elf\"");
    let composed = kex_copy_from(&elf, b"#!/bin/sh", b"#!/bin/sh", "rootfs");
    let words = ["pkg", "run", "tool"].map(|w| w.chars().collect::<Vec<char>>());
    let tokens: Vec<&[char]> = words.iter().map(Vec::as_slice).collect();
    let start_on = |silent: bool| {
        let mut disk = Silent;
        pkg::start(
            &tokens,
            &mut Io {
                read: &mut |path: &str| composed.files.get(path).cloned(),
                disk: silent.then_some(&mut disk as &mut dyn pkg::Disk),
                now_ms: &mut || 0,
                write: &mut |_: &str| {},
            },
        )
        .map(|_| ())
    };
    assert_eq!(start_on(false), Ok(()));
    assert!(matches!(
        start_on(true),
        Err(Refusal::Coded {
            code: "PKG_GUEST_DISK_READ",
            ..
        })
    ));
}

/// A disk that ends where the store would begin was made without one, and is
/// not said to be unreadable.
#[test]
fn a_disk_that_ends_before_the_store_has_none() {
    let (mut disk, _, _, _) = store_disk();
    disk.bytes.truncate(BASE);
    assert!(matches!(
        disk_run(&mut disk, "pkg undo").0,
        Err(Refusal::Coded {
            code: "PKG_GUEST_NO_STORE_DISK",
            ..
        })
    ));
}

#[test]
fn switching_and_undoing_ask_first_then_write_the_unused_slot() {
    let (mut disk, _, _, _) = store_disk();
    // Without --confirm nothing changes; the token comes back.
    let (result, out) = disk_run(&mut disk, "pkg undo --json");
    assert_eq!(result, Ok(()));
    assert_eq!(field(&out, "state"), "needs_confirmation");
    assert_eq!(field(&out, "from"), "2");
    assert_eq!(field(&out, "to"), "1");
    let token = field(&out, "confirm").to_string();
    assert!(disk_run(&mut disk, "pkg list").1.contains("user 世代 2"));
    // A wrong token is refused.
    assert!(matches!(
        disk_run(&mut disk, "pkg undo --confirm 0000").0,
        Err(Refusal::Coded {
            code: "PKG_GUEST_STALE_CONFIRMATION",
            ..
        })
    ));
    let (result, out) = disk_run(&mut disk, &format!("pkg undo --confirm {token} --json"));
    assert_eq!(result, Ok(()), "{out}");
    assert_eq!(field(&out, "state"), "done");
    assert_eq!(field(&out, "slot"), "1");
    let (_, out) = disk_run(&mut disk, "pkg list");
    assert!(out.contains("user 世代 1"), "{out}");
    // The same token again names a superblock that is no longer next.
    assert!(
        disk_run(&mut disk, &format!("pkg undo --confirm {token}"))
            .0
            .is_err()
    );
    // Back to 2 by number, now into slot 0.
    let (_, out) = disk_run(&mut disk, "pkg switch user 2 --json");
    let token = field(&out, "confirm").to_string();
    let (result, out) = disk_run(
        &mut disk,
        &format!("pkg switch user 2 --confirm {token} --json"),
    );
    assert_eq!(result, Ok(()), "{out}");
    assert_eq!(field(&out, "slot"), "0");
    assert!(disk_run(&mut disk, "pkg list").1.contains("user 世代 2"));
    assert!(matches!(
        disk_run(&mut disk, "pkg switch user 9").0,
        Err(Refusal::Coded {
            code: "PKG_GUEST_UNKNOWN_GENERATION",
            ..
        })
    ));
}

/// How the host stages `tool` 3.0 as user generation 3 in [`stage_three`].
struct Staging {
    /// The manifest text of 3.0.
    text: String,
    /// The gate summary filed with it.
    gate: Option<Gate>,
    /// Whether generation 3 names the current generation (2) as previous;
    /// otherwise it names generation 1.
    linked: bool,
}

impl Staging {
    fn passing() -> Self {
        Self {
            text: TOOL.replace("version = \"1.0\"", "version = \"3.0\""),
            gate: Some(Gate::passing()),
            linked: true,
        }
    }
}

/// The host stages tool 3.0 as user generation 3 behind the used range: the
/// proposed superblock first, then the objects and the index.
fn stage_three(
    disk: &mut MemDisk,
    image: &mut Image,
    system: &Generation,
    second: &Generation,
    staging: Staging,
) {
    let current = Superblock::decode(&image.bytes[..BLOCK]).unwrap();
    let proposal_at = image.bytes.len();
    image.bytes.resize(proposal_at + BLOCK, 0);
    let (three, m3) = image.tool_from(&staging.text, b"KEX-three");
    if let Some(gate) = staging.gate {
        image.gate(three, gate);
    }
    let previous = if staging.linked {
        PreviousGeneration {
            number: second.number,
            id: second.id(),
        }
    } else {
        let first = image
            .generations
            .iter()
            .find(|g| g.profile == Profile::User && g.number == 1)
            .unwrap();
        PreviousGeneration {
            number: 1,
            id: first.id,
        }
    };
    let third = image.generation_after(
        Profile::User,
        3,
        Some(previous),
        vec![GenerationPackage {
            name: m3.name.clone(),
            version: m3.version.clone(),
            kind: PackageKind::Kex,
            id: three,
        }],
    );
    let next = image.seal(current.sequence + 1, system, &third);
    let proposal = next.encode().unwrap();
    image.bytes[proposal_at..proposal_at + BLOCK].copy_from_slice(&proposal);
    let len = image.bytes.len();
    disk.bytes[BASE..BASE + len].copy_from_slice(&image.bytes);
}

#[test]
fn add_takes_the_update_the_host_staged_after_judging_it() {
    let (mut disk, mut image, system, second) = store_disk();
    assert!(matches!(
        disk_run(&mut disk, "pkg add").0,
        Err(Refusal::Coded {
            code: "PKG_GUEST_NOTHING_STAGED",
            ..
        })
    ));
    stage_three(
        &mut disk,
        &mut image,
        &system,
        &second,
        Staging {
            gate: None,
            ..Staging::passing()
        },
    );
    let (_, out) = disk_run(&mut disk, "pkg status --json");
    assert!(out.contains("\"staged\":{\"sequence\":2"), "{out}");
    // Judged: no gate record yet, so it waits for a person.
    let (result, out) = disk_run(&mut disk, "pkg add --json");
    assert_eq!(result, Ok(()), "{out}");
    assert_eq!(field(&out, "state"), "needs_confirmation");
    assert_eq!(field(&out, "decision"), "confirm");
    assert!(
        out.contains("\"name\":\"tool\",\"from\":\"2.0\",\"to\":\"3.0\""),
        "{out}"
    );
    assert!(out.contains("PKG_POLICY_GATE_MISSING"), "{out}");
    // The package asks for a file scope it already had: not widened.
    assert!(!out.contains("PKG_POLICY_CAPS_WIDENED"), "{out}");
    let token = field(&out, "confirm").to_string();
    let (result, out) = disk_run(&mut disk, &format!("pkg add --confirm {token} --json"));
    assert_eq!(result, Ok(()), "{out}");
    assert_eq!(field(&out, "state"), "applied");
    let (_, out) = disk_run(&mut disk, "pkg list");
    assert!(out.contains("user 世代 3") && out.contains("3.0"), "{out}");
    // The earlier generations stay in the store.
    let (_, out) = disk_run(&mut disk, "pkg gens --json");
    assert!(
        out.contains("\"number\":1") && out.contains("\"number\":2"),
        "{out}"
    );
}

#[test]
fn add_goes_in_by_itself_when_the_signed_gate_records_pass_and_every_condition_holds() {
    let (mut disk, mut image, system, second) = store_disk();
    stage_three(&mut disk, &mut image, &system, &second, Staging::passing());
    let (result, out) = disk_run(&mut disk, "pkg add --json");
    assert_eq!(result, Ok(()), "{out}");
    assert_eq!(field(&out, "state"), "applied_automatically");
    assert_eq!(field(&out, "decision"), "auto");
    assert_eq!(field(&out, "autonomy"), "auto-within-scope");
    assert!(out.contains("\"reasons\":[]"), "{out}");
    // The purpose check it went in on (condition 4): passed, and what was expected.
    assert!(
        out.contains("\"purpose\":\"pass\",\"expect\":\"3 乗\""),
        "{out}"
    );
    // Which evidence it went in on, for the record.
    assert!(
        out.contains("\"evidence\":[\"gr-00000000000a\",\"gr-00000000000b\",\"gr-00000000000c\"]"),
        "{out}"
    );
    assert!(out.contains("\"confirm\":null"), "{out}");
    let (_, out) = disk_run(&mut disk, "pkg list");
    assert!(out.contains("user 世代 3") && out.contains("3.0"), "{out}");
    // And it can go back: undo names generation 2.
    let (_, out) = disk_run(&mut disk, "pkg undo --json");
    assert_eq!(field(&out, "from"), "3");
    assert_eq!(field(&out, "to"), "2");
    // The screen form says the same.
    let (mut disk, mut image, system, second) = store_disk();
    stage_three(&mut disk, &mut image, &system, &second, Staging::passing());
    let (result, out) = disk_run(&mut disk, "pkg add");
    assert_eq!(result, Ok(()), "{out}");
    assert!(
        out.contains("判定 auto") && out.contains("証拠: gr-00000000000a"),
        "{out}"
    );
    assert!(
        out.contains("    目的: 合格（候補には有り、基準には無い、期待した見え方「3 乗」）"),
        "{out}"
    );
    // The person's form also leaves the JSON answer for a machine, marked
    // so that it goes to the serial log only.
    let copy = out
        .lines()
        .find_map(|l| l.strip_prefix(pkg::MACHINE_COPY))
        .expect("a machine copy");
    assert!(
        copy.starts_with("{\"schema\":\"kagiroi.pkg.add.v1\",\"state\":\"applied_automatically\""),
        "{copy}"
    );
}

/// One case per condition the guest can see: with that one missing, the
/// update waits for a person, names the condition, and changes nothing.
#[test]
fn add_waits_for_a_person_when_any_one_condition_is_missing() {
    let widened = TOOL
        .replace("version = \"1.0\"", "version = \"3.0\"")
        .replace(
            "fs = [\"work:rw\"]",
            "fs = [\"work:rw\", \"home:ro\"]\ndisplay = true",
        );
    let cases: Vec<(&str, Staging)> = vec![
        // 2. Wider caps than the version in use.
        (
            "PKG_POLICY_CAPS_WIDENED",
            Staging {
                text: widened,
                ..Staging::passing()
            },
        ),
        // 4. The gate summary: for another package, signed with an untrusted
        //    key, failed in the cloned VM.
        (
            "PKG_POLICY_GATE_OTHER_PACKAGE",
            Staging {
                gate: Some(Gate {
                    names: Some(Sha256Digest::of(b"another package")),
                    ..Gate::passing()
                }),
                ..Staging::passing()
            },
        ),
        (
            "PKG_POLICY_GATE_UNSIGNED",
            Staging {
                gate: Some(Gate {
                    seed: [7u8; 32],
                    ..Gate::passing()
                }),
                ..Staging::passing()
            },
        ),
        (
            "PKG_POLICY_GATE_FAILED",
            Staging {
                gate: Some(Gate {
                    vm_compare: GateResult::Fail,
                    ..Gate::passing()
                }),
                ..Staging::passing()
            },
        ),
        // 4. The comparison was not one in a cloned VM: processes started on
        //    the host, or a summary that names no method (made before the
        //    method was recorded).
        (
            "PKG_POLICY_COMPARE_NOT_VM",
            Staging {
                gate: Some(Gate {
                    compare_method: Some("host_process_start_compare"),
                    ..Gate::passing()
                }),
                ..Staging::passing()
            },
        ),
        (
            "PKG_POLICY_COMPARE_NOT_VM",
            Staging {
                gate: Some(Gate {
                    compare_method: None,
                    ..Gate::passing()
                }),
                ..Staging::passing()
            },
        ),
        // 4. The purpose (2026-12-09): not met, not checked (the request had
        //    no expected look, or a summary made before the purpose was
        //    recorded). Nothing was broken: the VM comparison passed.
        (
            "PKG_POLICY_PURPOSE_FAILED",
            Staging {
                gate: Some(Gate {
                    purpose: Some(GatePurpose::Fail),
                    ..Gate::passing()
                }),
                ..Staging::passing()
            },
        ),
        (
            "PKG_POLICY_PURPOSE_MISSING",
            Staging {
                gate: Some(Gate {
                    purpose: Some(GatePurpose::Unchecked),
                    expect: None,
                    ..Gate::passing()
                }),
                ..Staging::passing()
            },
        ),
        (
            "PKG_POLICY_PURPOSE_MISSING",
            Staging {
                gate: Some(Gate {
                    purpose: None,
                    expect: None,
                    ..Gate::passing()
                }),
                ..Staging::passing()
            },
        ),
        // 5. Generation 3 does not lead back to the current generation.
        (
            "PKG_POLICY_NO_ROLLBACK",
            Staging {
                linked: false,
                ..Staging::passing()
            },
        ),
        // 6. The summary names no source records.
        (
            "PKG_POLICY_NO_EVIDENCE",
            Staging {
                gate: Some(Gate {
                    records: Vec::new(),
                    ..Gate::passing()
                }),
                ..Staging::passing()
            },
        ),
    ];
    for (code, staging) in cases {
        let (mut disk, mut image, system, second) = store_disk();
        stage_three(&mut disk, &mut image, &system, &second, staging);
        let (result, out) = disk_run(&mut disk, "pkg add --json");
        assert_eq!(result, Ok(()), "{code}: {out}");
        assert_eq!(field(&out, "state"), "needs_confirmation", "{code}: {out}");
        assert_eq!(field(&out, "decision"), "confirm", "{code}: {out}");
        let codes: Vec<&str> = out
            .match_indices("\"code\":\"")
            .map(|(at, _)| field(&out[at..], "code"))
            .collect();
        assert_eq!(codes, [code], "{out}");
        let (_, out) = disk_run(&mut disk, "pkg list");
        assert!(out.contains("user 世代 2"), "{code}: {out}");
    }
}

/// The purpose result and the expected look are on the reason lines of both
/// forms (condition 4, 2026-12-09); the judgment itself is the format crate's.
#[test]
fn add_shows_the_purpose_check_on_the_reason_lines() {
    let cases = [
        (
            Some(GatePurpose::Fail),
            Some("3 乗"),
            "PKG_POLICY_PURPOSE_FAILED",
            "\"purpose\":\"fail\",\"expect\":\"3 乗\"",
            "    目的: 不合格（目的を達成していない、期待した見え方「3 乗」）",
        ),
        (
            Some(GatePurpose::Unchecked),
            None,
            "PKG_POLICY_PURPOSE_MISSING",
            "\"purpose\":\"none\",\"expect\":null",
            "    目的: なし（頼みに期待する見え方が無い）",
        ),
        (
            None,
            None,
            "PKG_POLICY_PURPOSE_MISSING",
            "\"purpose\":null,\"expect\":null",
            "    目的: なし（関門の記録の要約に目的の結果が無い）",
        ),
    ];
    for (purpose, expect, code, json, line) in cases {
        let staging = || Staging {
            gate: Some(Gate {
                purpose,
                expect,
                ..Gate::passing()
            }),
            ..Staging::passing()
        };
        let (mut disk, mut image, system, second) = store_disk();
        stage_three(&mut disk, &mut image, &system, &second, staging());
        let (_, out) = disk_run(&mut disk, "pkg add --json");
        assert_eq!(field(&out, "state"), "needs_confirmation", "{out}");
        assert!(out.contains(code) && out.contains(json), "{out}");
        let (mut disk, mut image, system, second) = store_disk();
        stage_three(&mut disk, &mut image, &system, &second, staging());
        let (_, out) = disk_run(&mut disk, "pkg add");
        assert!(out.contains("判定 confirm"), "{out}");
        assert!(out.contains(&format!("    {code} ")), "{out}");
        assert!(out.contains(line), "{out}");
    }
    // No gate summary: no purpose line (GATE_MISSING says it), null in JSON.
    let (mut disk, mut image, system, second) = store_disk();
    stage_three(
        &mut disk,
        &mut image,
        &system,
        &second,
        Staging {
            gate: None,
            ..Staging::passing()
        },
    );
    let (_, out) = disk_run(&mut disk, "pkg add --json");
    assert!(out.contains("\"purpose\":null,\"expect\":null"), "{out}");
    let (mut disk, mut image, system, second) = store_disk();
    stage_three(
        &mut disk,
        &mut image,
        &system,
        &second,
        Staging {
            gate: None,
            ..Staging::passing()
        },
    );
    let (_, out) = disk_run(&mut disk, "pkg add");
    assert!(!out.contains("目的:"), "{out}");
}

/// The host stages tool 3.0 (already in the store) again, as user generation
/// `number` on top of the current one: on the disk as it is now (the guest's
/// rollback record and index included), the way `image stage` merges the
/// disk's index with the store's.
fn restage_three(disk: &mut MemDisk, number: u64) {
    let region = &disk.bytes[BASE..];
    let mut reader =
        kagiroi_pkg_format::image_read::ImageReader::open(Region(region), LIMITS_FOR_TESTS)
            .unwrap();
    let current = *reader.superblock();
    let index = reader.index().clone();
    let now = reader.current(Profile::User).unwrap();
    let three = reader
        .index()
        .generation(Profile::User, 3)
        .map(|g| g.id)
        .unwrap();
    let tool3 = reader
        .generation(Profile::User, 3)
        .unwrap()
        .packages
        .clone();
    assert_eq!(tool3[0].version, "3.0");
    let _ = three;
    let generation = Generation::new(
        Profile::User,
        number,
        Some(PreviousGeneration {
            number: now.number,
            id: now.id(),
        }),
        tool3,
    )
    .unwrap();
    let bytes = generation.to_canonical().into_bytes();
    let proposal_at = current.used_blocks as usize * BLOCK;
    let object_at = proposal_at + BLOCK;
    let mut objects = index.objects.clone();
    objects.push(ObjectRef {
        sha256: generation.id(),
        offset: object_at as u64,
        length: bytes.len() as u64,
    });
    let mut generations = index.generations.clone();
    generations.push(GenerationRef {
        profile: Profile::User,
        number,
        id: generation.id(),
    });
    let next_index = ImageIndex::new(objects, index.packages.clone(), generations)
        .unwrap()
        .with_gates(index.gates.clone())
        .unwrap()
        .with_rollbacks(index.rollbacks.clone())
        .unwrap();
    let index_bytes = next_index.encode();
    let index_at = object_at + bytes.len().div_ceil(BLOCK) * BLOCK;
    let end = index_at + index_bytes.len().div_ceil(BLOCK) * BLOCK;
    let next = Superblock {
        sequence: current.sequence + 1,
        used_blocks: (end / BLOCK) as u64,
        index_offset: index_at as u64,
        index_length: index_bytes.len() as u64,
        index_sha256: Sha256Digest::of(&index_bytes),
        user: CurrentGeneration {
            number,
            id: generation.id(),
        },
        ..current
    };
    let base = BASE;
    disk.bytes[base + object_at..base + object_at + bytes.len()].copy_from_slice(&bytes);
    disk.bytes[base + index_at..base + index_at + index_bytes.len()].copy_from_slice(&index_bytes);
    disk.bytes[base + proposal_at..base + proposal_at + BLOCK]
        .copy_from_slice(&next.encode().unwrap());
}

const LIMITS_FOR_TESTS: kagiroi_pkg_format::image_read::ReadLimits =
    kagiroi_pkg_format::image_read::ReadLimits {
        whole_bytes: 16 << 20,
        window_bytes: 64 << 10,
    };

/// The supervisor rolled back a version `pkg add` put in: the store follows
/// (a rollback record, the previous generation current, both through the
/// writer rules), `pkg gens` and `pkg status` show it, and the same version
/// staged again waits for a person.
#[test]
fn a_supervisor_rollback_makes_the_previous_generation_current_and_marks_the_version() {
    let (mut disk, mut image, system, second) = store_disk();
    stage_three(&mut disk, &mut image, &system, &second, Staging::passing());
    let (result, out) = disk_run(&mut disk, "pkg add --json");
    assert_eq!(result, Ok(()), "{out}");
    assert_eq!(field(&out, "state"), "applied_automatically");
    // The supervisor's line, as it comes out of its terminal, in two pieces.
    let mut split = pkg::rollback::Splitter::default();
    let mut asked = Vec::new();
    let mut shown = split.feed(
        "[入れ替え] 戻した: tool 3.0 → 2.0\n\u{1}kagiroi-store rollback tool 3.0 2.0 user 3 ab12"
            .as_bytes(),
        &mut |w| asked.push(w.to_string()),
    );
    shown.extend(split.feed(
        b"cd34 7 1765000000000 no_health_within_20.0s\nnext \x01 line\n",
        &mut |w| asked.push(w.to_string()),
    ));
    assert_eq!(
        String::from_utf8(shown).unwrap(),
        "[入れ替え] 戻した: tool 3.0 → 2.0\nnext \u{1} line\n"
    );
    assert_eq!(asked.len(), 1);
    let request = pkg::rollback::parse_request(&asked[0]).unwrap();
    assert_eq!(request.generation, 3);
    assert_eq!(request.at_unix_ms, Some(1_765_000_000_000));
    assert!(pkg::rollback::parse_request("rollback tool 3.0 2.0 root 3 ab 7 - x").is_err());
    assert!(pkg::rollback::parse_request("rollback tool 3.0 2.0 user 3 ab 7 - no health").is_err());

    let outcome = pkg::rollback::apply(&request, &mut disk).unwrap();
    assert_eq!(outcome.state, "rolled_back", "{outcome:?}");
    assert_eq!((outcome.from, outcome.to), (Some(3), Some(2)));
    let answer = pkg::rollback::outcome_json(&request, &Ok(outcome.clone()));
    assert!(
        answer.starts_with("{\"schema\":\"kagiroi.pkg.rollback.v1\",\"state\":\"rolled_back\""),
        "{answer}"
    );
    let line = pkg::rollback::supervisor_line(&request, &Ok(outcome));
    assert!(
        line.starts_with("{\"op\":\"store_result\",\"schema\":"),
        "{line}"
    );
    assert!(
        line.contains("\"supervisor\":{\"session\":\"ab12cd34\",\"seq\":7"),
        "{line}"
    );

    let (_, out) = disk_run(&mut disk, "pkg list");
    assert!(out.contains("user 世代 2"), "{out}");
    let (_, out) = disk_run(&mut disk, "pkg gens --json");
    assert!(
        out.contains("\"rollbacks\":[{\"profile\":\"user\",\"package\":\"sha256:"),
        "{out}"
    );
    assert!(
        out.contains(
            "\"name\":\"tool\",\"version\":\"3.0\",\"back_to\":\"2.0\",\"from_generation\":3,\"to_generation\":2,\"reason\":\"no_health_within_20.0s\",\"by\":\"kagiroi-live-swap\",\"session\":\"ab12cd34\",\"seq\":7,\"at_unix_ms\":1765000000000"
        ),
        "{out}"
    );
    let (_, out) = disk_run(&mut disk, "pkg gens");
    assert!(
        out.contains("戻した: tool 3.0 → 2.0（user 世代 3 → 2、理由 no_health_within_20.0s"),
        "{out}"
    );
    let (_, out) = disk_run(&mut disk, "pkg status --json");
    assert!(out.contains("\"rollbacks\":[{"), "{out}");
    let (_, out) = disk_run(&mut disk, "pkg status");
    assert!(out.contains("戻した記録 1 件"), "{out}");
    // Generation 3 stays: a person can still switch to it.
    let (_, out) = disk_run(&mut disk, "pkg switch user 3 --json");
    assert_eq!(field(&out, "state"), "needs_confirmation");
    let (result, out) = disk_run(&mut disk, "pkg verify");
    assert_eq!(result, Ok(()), "{out}");

    // The same rollback again writes nothing.
    let again = pkg::rollback::apply(&request, &mut disk).unwrap();
    assert_eq!(again.state, "unchanged");
    // A version that is not the store's current one is left alone.
    let other = pkg::rollback::parse_request(
        "rollback tool 9.0 2.0 user 3 ab12cd34 8 - no_health_within_20.0s",
    )
    .unwrap();
    assert_eq!(
        pkg::rollback::apply(&other, &mut disk).unwrap().state,
        "unchanged"
    );

    // The host stages the same 3.0 again (generation 4 on top of 2): every
    // condition holds but it was rolled back, so it waits for a person.
    restage_three(&mut disk, 4);
    let (result, out) = disk_run(&mut disk, "pkg add --json");
    assert_eq!(result, Ok(()), "{out}");
    assert_eq!(field(&out, "state"), "needs_confirmation", "{out}");
    let codes: Vec<&str> = out
        .match_indices("\"code\":\"")
        .map(|(at, _)| field(&out[at..], "code"))
        .collect();
    assert_eq!(codes, ["PKG_POLICY_ROLLED_BACK"], "{out}");
    let token = field(&out, "confirm").to_string();
    let (result, out) = disk_run(&mut disk, &format!("pkg add --confirm {token} --json"));
    assert_eq!(result, Ok(()), "{out}");
    assert_eq!(field(&out, "state"), "applied");
}

// The running desktop (`src/shell/pkg_live.rs`) -------------------------------

use kagiroi_pkg_format::live_code::{Access, BLOCK as LIVE_BLOCK, LiveCode, Segment};
use kagiroi_pkg_format::live_data::{Form, Root, Shape, Shapes};
use pkg::core_code::{Change, Ground, Outcome, Part, Rebuilt, TRIAL_MS};
use pkg::live::{Ask, Desk, LIVE_EVENT, LOOK_MS, Leads, Lines, Live, Said, Tone};
use update_board::{
    ShellPackageStateV1 as State, ShellReachV1 as Reach, ShellStoreyV1 as Storey,
    ShellUpdateWayV1 as Way,
};

/// A desktop that writes down what it is asked to do.
struct FakeDesk {
    disk: MemDisk,
    runs: bool,
    /// What the supervisor's input still takes.
    room: usize,
    started: Vec<String>,
    fed: String,
    events: Vec<String>,
    notices: Vec<(Tone, String)>,
    /// Another request has the disk.
    busy: bool,
    /// Where the last notice's button leads.
    leads: Leads,
    ground: FakeGround,
    kernel: FakeKernel,
    /// What the search was given to offer, and how often.
    programs: (usize, Vec<(String, String)>),
    /// The launches it was asked to open again.
    opened: Vec<u64>,
}

/// A Kernel that takes newer code.
#[derive(Default)]
struct FakeKernel {
    /// What it was handed, the head's page first.
    file: Vec<u8>,
    runs: u64,
    /// It starts the machine again when it stops.
    again: bool,
    /// Why it takes none.
    refuses: Option<&'static str>,
    /// Why it does not enter one it took.
    stays: Option<&'static str>,
    outcome: Option<Outcome>,
}

impl Ground for FakeKernel {
    fn begin(&mut self, page: &[u8]) -> Result<u64, String> {
        self.file = page.to_vec();
        self.refuses.map_or(Ok(0x5f00_0000), |why| Err(why.into()))
    }
    fn hand(&mut self, bytes: &[u8]) -> Result<(), String> {
        self.file.extend_from_slice(bytes);
        Ok(())
    }
    fn switch(&mut self, change: Change) {
        self.outcome = Some(match self.stays {
            Some(why) => Outcome::Stayed(why.into()),
            None => {
                self.runs = change.to.entry;
                self.again = change.again;
                Outcome::Went(Rebuilt::default())
            }
        });
    }
    fn outcome(&mut self) -> Option<Outcome> {
        self.outcome.take()
    }
    fn keep(&mut self) {
        self.again = true;
    }
}

/// The memory the desktop's own code lies in.
#[derive(Default)]
struct FakeGround {
    blocks: BTreeMap<u64, Vec<u8>>,
    settled: Vec<Access>,
    /// The entry in charge and how many places it brought for its trial.
    runs: (u64, Option<usize>),
    kept: usize,
    outcome: Option<Outcome>,
    /// Why the values cannot be rebuilt.
    refuses: Option<&'static str>,
}

/// The started image: its code and its constants.
const OWN: u64 = 0x20_0000;
const OWN_BYTES: u64 = 3 * 1024 * 1024;

fn own_byte(address: u64) -> u8 {
    (address % 251) as u8
}

impl Ground for FakeGround {
    fn own(&self, start: u64, length: u64) -> Option<&[u8]> {
        (start >= OWN && start + length <= OWN + OWN_BYTES)
            .then(|| &*Vec::leak((start..start + length).map(own_byte).collect()))
    }
    fn take(&mut self, address: u64) -> bool {
        let block = vec![0; LIVE_BLOCK as usize];
        self.blocks.len() < 8 && self.blocks.insert(address, block).is_none()
    }
    fn fill(&mut self, address: u64, bytes: &[u8]) {
        for (at, byte) in (address..).zip(bytes) {
            self.blocks.get_mut(&(at & !(LIVE_BLOCK - 1))).unwrap()[(at % LIVE_BLOCK) as usize] =
                *byte;
        }
    }
    fn settle(&mut self, segment: &Segment) -> bool {
        self.settled.push(segment.access);
        true
    }
    fn give_back(&mut self, address: u64) {
        assert!(self.blocks.remove(&address).is_some());
    }
    fn switch(&mut self, change: Change) {
        assert_eq!(change.from.entry, self.runs.0);
        // What no one can write is known of every version.
        let [(code, length), constants] = change.to.fixed;
        assert!(change.to.entry == 0 || (code..code + length).contains(&change.to.entry));
        assert!(length != 0 && constants.1 != 0, "{:x?}", change.to.fixed);
        // The loop finds every version from the last one that came.
        let known = std::iter::successors(Some(change.newest), |code| code.older);
        let known: Vec<u64> = known.map(|code| code.entry).collect();
        assert!(
            known.contains(&change.to.entry) && known.ends_with(&[0]),
            "{known:?}"
        );
        self.outcome = Some(match self.refuses {
            Some(why) => Outcome::Stayed(why.into()),
            None => {
                self.runs = (
                    change.to.entry,
                    change.trial.then_some(change.to.words.len()),
                );
                Outcome::Went(Rebuilt::default())
            }
        });
    }
    fn keep(&mut self) {
        self.kept += 1;
    }
    fn outcome(&mut self) -> Option<Outcome> {
        self.outcome.take()
    }
}

/// The shapes of a version whose one static is a table of `rows` functions
/// that the Kernel knows too, so that another length cannot be reached.
fn shapes(rows: u64) -> Shapes {
    let shape = |form, size| Shape {
        name: 1,
        say: 0,
        size,
        align: 8,
        library: false,
        shared: size != 8,
        natural: true,
        form,
        start: None,
    };
    Shapes {
        words: vec!["rows".into()],
        shapes: vec![
            shape(Form::Row { of: 1, count: rows }, rows * 8),
            Shape {
                name: 2,
                ..shape(Form::Function, 8)
            },
        ],
        roots: vec![Root {
            name: 3,
            say: 0,
            at: 0x40_0000,
            of: 0,
            image: Vec::new(),
        }],
        state: Some(0),
        code: Vec::new(),
    }
}

/// Code for a desktop whose own code hashes to `base_digest`.
fn live_code(slot: u64, base_digest: [u8; 32]) -> (LiveCode, Vec<u8>) {
    live_code_with(slot, base_digest, 2)
}

/// The same with [`shapes`] of `rows` for a desktop started with 2.
fn live_code_with(slot: u64, base_digest: [u8; 32], rows: u64) -> (LiveCode, Vec<u8>) {
    let tables = [shapes(2).encode(), shapes(rows).encode()];
    let segment = |access, place: u64, offset, file| Segment {
        access,
        address: slot + place * LIVE_BLOCK,
        offset,
        file,
        size: file + 100,
    };
    let code = LiveCode {
        entry: slot + 16,
        base: [(OWN, 2 * 1024 * 1024), (OWN + 2 * 1024 * 1024 + 8, 4096)],
        base_digest,
        segments: [
            segment(Access::Code, 0, 4096, 300_000),
            segment(Access::Constants, 1, 307_200, 5_000),
            segment(Access::Data, 2, 315_392, 10),
        ],
        words: 3,
        shapes: [tables[0].len() as u64, tables[1].len() as u64],
    };
    let mut bytes = code.encode().unwrap();
    bytes.resize(code.shapes_offset() as usize, 0);
    for (n, byte) in bytes[4096..].iter_mut().enumerate() {
        *byte = (n % 241) as u8;
    }
    bytes.extend(tables.concat());
    (code, bytes)
}

fn own_digest() -> [u8; 32] {
    let (code, _) = live_code(0x1000_0000, [0; 32]);
    let own: Vec<u8> = code
        .base
        .iter()
        .flat_map(|&(start, length)| (start..start + length).map(own_byte))
        .collect();
    Sha256Digest::of(&own).0
}

impl FakeDesk {
    fn new(disk: MemDisk) -> Self {
        Self {
            disk,
            runs: false,
            room: usize::MAX,
            started: Vec::new(),
            fed: String::new(),
            events: Vec::new(),
            notices: Vec::new(),
            busy: false,
            leads: Leads::Nowhere,
            ground: FakeGround::default(),
            kernel: FakeKernel::default(),
            programs: Default::default(),
            opened: Vec::new(),
        }
    }

    fn said(&mut self) -> String {
        let said: Vec<String> = self.notices.drain(..).map(|(_, text)| text).collect();
        said.join("\n")
    }

    fn requests(&mut self) -> Vec<String> {
        std::mem::take(&mut self.fed)
            .lines()
            .map(String::from)
            .collect()
    }
}

impl Desk for FakeDesk {
    fn disk(&mut self) -> Option<&mut dyn pkg::Disk> {
        (!self.busy).then_some(&mut self.disk)
    }
    fn machine(&mut self, part: Part) -> Option<(Option<&mut dyn pkg::Disk>, &mut dyn Ground)> {
        let disk = (!self.busy).then_some(&mut self.disk as &mut dyn pkg::Disk);
        Some(match part {
            Part::Desktop => (disk, &mut self.ground),
            Part::Kernel => (disk, &mut self.kernel),
        })
    }
    fn supervisor_runs(&mut self) -> bool {
        self.runs
    }
    fn start_supervisor(&mut self, program: &str) -> Result<(), String> {
        self.started.push(program.into());
        self.runs = true;
        Ok(())
    }
    fn feed_supervisor(&mut self, bytes: &[u8]) -> bool {
        if bytes.len() > self.room {
            return false;
        }
        self.room -= bytes.len();
        self.fed.push_str(std::str::from_utf8(bytes).unwrap());
        true
    }
    fn programs(&mut self, programs: Vec<crate::ui::shell::ShellInstalledV1>) {
        let told = programs.into_iter().map(|one| (one.title, one.line));
        self.programs = (self.programs.0 + 1, told.collect());
    }
    fn open_again(&mut self, launch: u64) {
        self.opened.push(launch);
    }
    fn next_event(&mut self) -> Option<String> {
        (!self.events.is_empty()).then(|| format!("{LIVE_EVENT}{}\n", self.events.remove(0)))
    }
    fn notice(&mut self, tone: Tone, text: &str, leads: Leads) {
        self.leads = leads;
        self.notices.push((tone, text.into()));
    }
    fn record(&mut self, line: &str) {
        assert!(line.starts_with("{\"schema\":\"kagiroi.update.v1\"") && line.ends_with("}\n"));
        assert!(
            line.is_ascii(),
            "the serial line carries ASCII only: {line}"
        );
    }
    fn clock(&mut self) -> String {
        "14:02".into()
    }
}

/// A store with the supervisor in the system profile and `clock` 1.0 for the user.
fn live_store() -> (FakeDesk, Image, Generation, Generation) {
    let mut image = Image::new();
    let supervisor = image.server("kagiroi-live-swap", "0.1.0");
    let clock = image.server("clock", "1.0");
    let system = image.generation(Profile::System, 1, None, vec![supervisor]);
    let user = image.generation(Profile::User, 1, None, vec![clock]);
    let superblock = image.seal(1, &system, &user);
    image.bytes[..BLOCK].copy_from_slice(&superblock.encode().unwrap());
    (FakeDesk::new(disk_with(&image.bytes)), image, system, user)
}

/// The host stages a new generation of the profile `before` is the current one
/// of; `other` stays the current one of the other profile.
fn stage(
    desk: &mut FakeDesk,
    image: &mut Image,
    before: &Generation,
    other: &Generation,
    packages: impl FnOnce(&mut Image) -> Vec<GenerationPackage>,
) -> Generation {
    // What the guest wrote since (a rollback's record) is kept.
    let region = &desk.disk.bytes[BASE..];
    let reader =
        kagiroi_pkg_format::image_read::ImageReader::open(Region(region), LIMITS_FOR_TESTS)
            .unwrap();
    let current = *reader.superblock();
    let index = reader.index();
    image.objects = index.objects.clone();
    image.packages = index.packages.clone();
    image.generations = index.generations.clone();
    image.rollbacks = index.rollbacks.clone();
    let at = current.used_blocks as usize * BLOCK;
    image.bytes = region[..at].to_vec();
    image.bytes.resize(at + BLOCK, 0);
    let packages = packages(image);
    let profile = before.profile;
    let number = 1 + image
        .generations
        .iter()
        .filter(|g| g.profile == profile)
        .map(|g| g.number)
        .max()
        .unwrap();
    let next = image.generation(profile, number, Some(before), packages);
    let superblock = match profile {
        Profile::System => image.seal(current.sequence + 1, &next, other),
        Profile::User => image.seal(current.sequence + 1, other, &next),
        Profile::Shelf => unreachable!("the shelf is never staged alone"),
    };
    image.bytes[at..at + BLOCK].copy_from_slice(&superblock.encode().unwrap());
    let end = BASE + image.bytes.len();
    let room = desk.disk.bytes.len().max(end);
    desk.disk.bytes.resize(room, 0);
    desk.disk.bytes[BASE + at..end].copy_from_slice(&image.bytes[at..]);
    next
}

fn update(live: &mut Live, desk: &mut FakeDesk, words: &[&str]) -> (Result<(), Refusal>, String) {
    let mut out = String::new();
    let result = live.command(words, desk, &mut |text| out.push_str(text));
    (result, out)
}

fn status_json(live: &mut Live, desk: &mut FakeDesk) -> String {
    let (result, out) = update(live, desk, &["status", "--json"]);
    assert_eq!(result, Ok(()), "{out}");
    assert_eq!(out.lines().count(), 1, "{out}");
    assert!(out.starts_with('{') && out.trim_end().ends_with('}'));
    assert_eq!(field(&out, "schema"), "kagiroi.update.status.v1");
    assert_eq!(field(&out, "role"), "diagnostic_fallback");
    assert!(out.contains("\"acceptance_eligible\":false"));
    assert!(out.contains("\"release_proof\":false"));
    out
}

/// These fixtures contain flat package rows with no braces in their strings.
fn status_row<'a>(out: &'a str, name: &str) -> &'a str {
    let key = format!("\"name\":\"{name}\"");
    let (_, packages) = out.split_once("\"packages\":[").expect("package inventory");
    let mut rows = packages.split('{').filter(|row| row.contains(&key));
    let row = rows.next().expect("installed package");
    assert!(rows.next().is_none(), "duplicate row for {name}");
    row
}

#[test]
fn update_status_neither_confirms_a_proposal_nor_replaces_a_previous_confirmation() {
    let (mut desk, mut image, system, first) = live_store();
    let mut live = Live::new();
    stage(&mut desk, &mut image, &first, &system, |image| {
        vec![image.server("clock", "1.1")]
    });
    let original = desk.disk.bytes.clone();
    let (result, text) = update(&mut live, &mut desk, &["status"]);
    assert_eq!(result, Ok(()));
    assert!(
        text.contains("更新状況") && text.contains("clock"),
        "{text}"
    );
    assert_eq!(live.offered(), None);
    let out = status_json(&mut live, &mut desk);
    assert!(out.contains("\"auto\":false"));
    assert_eq!(out.matches("\"name\":").count(), 2);
    let row = status_row(&out, "clock");
    assert_eq!(field(row, "profile"), "user");
    assert_eq!(field(row, "generation"), "1");
    assert_eq!(field(row, "id"), first.packages[0].id.to_text());
    assert_eq!(field(row, "installed"), "1.0");
    assert_eq!(field(row, "state"), "unobserved");
    for key in ["running", "reason", "progress_permille", "trial_until_ms"] {
        assert!(row.contains(&format!("\"{key}\":null")), "{row}");
    }
    assert_eq!(live.offered(), None);
    assert_eq!(desk.disk.bytes, original);
    let (result, text) = update(&mut live, &mut desk, &["apply"]);
    assert_eq!(result, Ok(()));
    assert!(text.contains("もう一度 update apply"), "{text}");
    let offered = live.offered().expect("first apply showed the proposal");
    assert_eq!(status_json(&mut live, &mut desk), out);
    assert_eq!(live.offered(), Some(offered));
    assert_eq!(desk.disk.bytes, original);
    assert_eq!(update(&mut live, &mut desk, &["apply"]).0, Ok(()));
    let out = status_json(&mut live, &mut desk);
    let row = status_row(&out, "clock");
    assert_eq!(field(row, "generation"), "2");
    assert_eq!(field(row, "installed"), "1.1");
}

#[test]
fn update_status_separates_observed_versions_from_installed_versions() {
    let (mut desk, ..) = live_store();
    let mut live = Live::new();
    live.step(0, &mut desk);
    live.step(1, &mut desk);
    let out = status_json(&mut live, &mut desk);
    let supervisor = status_row(&out, "kagiroi-live-swap");
    assert_eq!(field(supervisor, "profile"), "system");
    assert_eq!(field(supervisor, "state"), "running");
    assert!(supervisor.contains("\"running\":null"));
    for (event, state, version) in [
        ("started clock - 0.9 - deployed", "different", "0.9"),
        ("started clock - 1.0 - live_swap", "trial", "1.0"),
        ("applied clock 0.9 1.0 41 unknown", "running", "1.0"),
        ("stopped clock 1.0 - - deadline", "stopped", "null"),
    ] {
        desk.events.push(event.into());
        live.step(2, &mut desk);
        let out = status_json(&mut live, &mut desk);
        let row = status_row(&out, "clock");
        assert_eq!(field(row, "installed"), "1.0");
        assert_eq!(field(row, "state"), state, "{row}");
        assert_eq!(field(row, "running"), version, "{row}");
        assert!(row.contains("\"trial_until_ms\":null"), "{row}");
        if state == "stopped" {
            assert_eq!(field(row, "reason"), "返事が来なくなった");
        }
    }
}

#[test]
fn update_status_reports_the_desktop_trial_and_refusal() {
    let (_, bytes) = live_code(0x1000_0000, own_digest());
    let (mut desk, .., mut live, now) = with_new_code(&bytes);
    settle(&mut live, &mut desk, now);
    let out = status_json(&mut live, &mut desk);
    let trial = status_row(&out, "kagiroi-desktop");
    assert_eq!(field(trial, "state"), "trial");
    assert_eq!(field(trial, "running"), "2.0");
    assert_eq!(field(trial, "trial_until_ms"), (now + TRIAL_MS).to_string());
    live.step(now + TRIAL_MS, &mut desk);
    let out = status_json(&mut live, &mut desk);
    let stable = status_row(&out, "kagiroi-desktop");
    assert_eq!(field(stable, "state"), "running");
    assert!(stable.contains("\"trial_until_ms\":null"));

    let (_, other) = live_code(0x1000_0000, [7; 32]);
    let (mut desk, .., mut live, now) = with_new_code(&other);
    settle(&mut live, &mut desk, now);
    let out = status_json(&mut live, &mut desk);
    let refused = status_row(&out, "kagiroi-desktop");
    assert_eq!(field(refused, "state"), "refused");
    assert_eq!(field(refused, "installed"), "2.0");
    assert_eq!(field(refused, "running"), "起動した版");
    assert!(field(refused, "reason").contains("いま起動している版"));
}

#[test]
fn update_status_filters_names_and_does_not_assign_one_event_to_two_profiles() {
    for version in ["1.0", "2.0"] {
        let mut image = Image::new();
        let supervisor = image.server("kagiroi-live-swap", "0.1.0");
        let other = image.server("clock", version);
        let clock = image.server("clock", "1.0");
        let system = image.generation(Profile::System, 1, None, vec![supervisor, other]);
        let user = image.generation(Profile::User, 1, None, vec![clock]);
        let sb = image.seal(1, &system, &user);
        image.bytes[..BLOCK].copy_from_slice(&sb.encode().unwrap());
        let mut desk = FakeDesk::new(disk_with(&image.bytes));
        let mut live = Live::new();
        live.step(0, &mut desk);
        desk.events.push("started clock - 1.0 - deployed".into());
        live.step(1, &mut desk);
        let (result, out) = update(
            &mut live,
            &mut desk,
            &["status", "--name", "clock", "--json"],
        );
        result.unwrap();
        assert_eq!(out.matches("\"state\":\"ambiguous\"").count(), 2);
        assert_eq!(out.matches("\"running\":null").count(), 2);
        assert!(!out.contains("kagiroi-live-swap"));
        for args in [&["status"][..], &[]] {
            let (result, text) = update(&mut live, &mut desk, args);
            result.unwrap();
            assert_eq!(text.matches("同名のため稼働版を特定できません").count(), 2);
            assert!(text.contains("system") && text.contains("user"));
        }
    }
}

#[test]
fn update_status_a_missing_name_returns_an_empty_list_and_never_selects_all() {
    let (mut desk, ..) = live_store();
    let mut live = Live::new();
    let (result, out) = update(
        &mut live,
        &mut desk,
        &["status", "--name", "nothing", "--json"],
    );
    result.unwrap();
    assert!(out.contains("\"filter\":\"nothing\",\"packages\":[]"));
    for args in [
        &["status", "--name"][..],
        &["status", "--name", "../x"],
        &["status", "--name", "clock", "apply"],
    ] {
        assert_eq!(update(&mut live, &mut desk, args).0, Err(Refusal::Misused));
    }
}

#[test]
fn update_status_rejects_unknown_options_and_cannot_report_a_busy_disk_as_empty() {
    let (mut desk, ..) = live_store();
    let mut live = Live::new();
    assert_eq!(update(&mut live, &mut desk, &["auto", "on"]).0, Ok(()));
    assert!(status_json(&mut live, &mut desk).contains("\"auto\":true"));
    for words in [&["status", "apply"][..], &["status", "--json", "undo"]] {
        assert_eq!(update(&mut live, &mut desk, words).0, Err(Refusal::Misused));
    }
    desk.busy = true;
    let (result, out) = update(&mut live, &mut desk, &["status", "--json"]);
    assert!(matches!(
        result,
        Err(Refusal::Coded {
            code: "PKG_GUEST_DISK_BUSY",
            ..
        })
    ));
    assert!(out.is_empty(), "{out}");
}

/// A desktop that looked at its store once, with `code` proposed for itself.
fn with_new_code(code: &[u8]) -> (FakeDesk, Image, Generation, Generation, Live, u64) {
    with_new(&[(Part::Desktop, code)])
}

/// The same with code for each of `parts`.
fn with_new(parts: &[(Part, &[u8])]) -> (FakeDesk, Image, Generation, Generation, Live, u64) {
    let (mut desk, mut image, system, user) = live_store();
    let supervisor = system.packages[0].clone();
    let mut live = Live::new();
    live.step(1_000, &mut desk);
    let next = stage(&mut desk, &mut image, &system, &user, |image| {
        let new = parts
            .iter()
            .map(|(part, code)| image.core(*part, "2.0", code));
        new.chain([supervisor]).collect()
    });
    live.step(1_000 + LOOK_MS, &mut desk);
    let (_, out) = update(&mut live, &mut desk, &[]);
    // The Kernel too waits for a person, whose press on the card is enough.
    assert!(matches!(desk.leads, Leads::Apply(_)), "{:?}", desk.leads);
    for (part, _) in parts {
        let told = format!(
            "{} 2.0（新しい）  開いている物をそのままに替わる",
            part.package()
        );
        assert!(out.contains(&told), "{out}");
    }
    let (result, out) = update(&mut live, &mut desk, &["apply"]);
    assert_eq!(result, Ok(()), "{out}");
    desk.said();
    // Free space, where the desktop notes what it tries.
    let free = desk.disk.bytes.len() + (5 << 20);
    desk.disk.bytes.resize(free, 0);
    (desk, image, next, user, live, 1_001 + LOOK_MS)
}

/// The machine starts again with what is on the disk.
fn start_again(desk: &mut FakeDesk) -> Live {
    desk.ground = FakeGround::default();
    desk.kernel = FakeKernel::default();
    desk.said();
    Live::new()
}

/// Steps until `live` has nothing to do at once; gives how many it took.
fn settle(live: &mut Live, desk: &mut FakeDesk, now: u64) -> usize {
    (1..200)
        .find(|_| {
            live.step(now, desk);
            live.next_look(now) != Some(now)
        })
        .expect("the loading ends")
}

#[test]
fn the_desktop_goes_on_with_new_code_and_back() {
    let (code, bytes) = live_code(0x1000_0000, own_digest());
    let (mut desk, mut image, system, user, mut live, now) = with_new_code(&bytes);
    // Another request has the disk for a while: the step goes on without it.
    live.step(now, &mut desk);
    desk.busy = true;
    for _ in 0..3 {
        live.step(now, &mut desk);
    }
    desk.busy = false;
    let steps = settle(&mut live, &mut desk, now);
    assert!((4..12).contains(&steps), "{steps} short steps");
    assert_eq!(desk.ground.runs, (code.entry, Some(3)));
    assert_eq!(
        desk.ground.settled,
        [Access::Code, Access::Constants, Access::Data]
    );
    assert_eq!(
        desk.said(),
        "デスクトップ本体を 2.0 に替えました。開いている物はそのままです"
    );
    for segment in &code.segments {
        let block = &desk.ground.blocks[&segment.address];
        let (at, file) = (segment.offset as usize, segment.file as usize);
        assert_eq!(block[..file], bytes[at..at + file]);
        assert!(block[file..].iter().all(|&byte| byte == 0));
    }
    let (_, out) = update(&mut live, &mut desk, &[]);
    assert!(out.contains("kagiroi-desktop 2.0  試している"), "{out}");

    live.step(now + TRIAL_MS, &mut desk);
    assert_eq!(desk.ground.kept, 1);
    let (_, out) = update(&mut live, &mut desk, &[]);
    assert!(out.contains("kagiroi-desktop 2.0  動いている"), "{out}");

    // Back at once, and again to what is in memory already.
    let later = now + 2 * TRIAL_MS;
    assert_eq!(update(&mut live, &mut desk, &["undo"]).0, Ok(()));
    settle(&mut live, &mut desk, later);
    assert_eq!(desk.ground.runs, (0, None));
    let reads = desk.ground.settled.len();
    let at = image.bytes.len();
    let next = image.seal(9, &system, &user);
    desk.disk.bytes[BASE..BASE + BLOCK].copy_from_slice(&next.encode().unwrap());
    desk.disk.bytes[BASE + at..BASE + image.bytes.len()].copy_from_slice(&image.bytes[at..]);
    settle(&mut live, &mut desk, later + LOOK_MS);
    assert_eq!(desk.ground.runs, (code.entry, None));
    assert_eq!(desk.ground.settled.len(), reads);

    // The next start of the same desktop goes on there without a word.
    desk.ground = FakeGround::default();
    desk.said();
    let mut live = Live::new();
    settle(&mut live, &mut desk, 1_000);
    assert_eq!(desk.ground.runs, (code.entry, Some(3)));
    assert_eq!(desk.said(), "");
}

#[test]
fn new_code_that_fails_is_left_for_good() {
    let (code, bytes) = live_code(0x1000_0000, own_digest());
    let (mut desk, .., mut live, now) = with_new_code(&bytes);
    settle(&mut live, &mut desk, now);
    assert_eq!(desk.ground.runs.0, code.entry);
    desk.said();
    // What the loop does on a panic of the version on trial.
    desk.ground.outcome = Some(Outcome::Left {
        why: "panicked at view.rs:3:\nno looks".into(),
        rebuilt: Rebuilt::default(),
    });
    desk.ground.runs = (0, None);
    live.step(now + 5, &mut desk);
    assert_eq!(
        desk.said(),
        "デスクトップ本体 2.0 はうまく動かなかったので、もとの版に戻しました"
    );
    settle(&mut live, &mut desk, now + LOOK_MS);
    assert_eq!(desk.ground.runs, (0, None));
    let (_, out) = update(&mut live, &mut desk, &[]);
    assert!(
        out.contains("2.0 → 起動した版 に戻した: panicked at view.rs:3: no looks"),
        "{out}"
    );

    // Nor does the next start of the desktop try it.
    desk.ground = FakeGround::default();
    let mut live = Live::new();
    settle(&mut live, &mut desk, 1_000);
    assert_eq!(desk.ground.runs, (0, None));
    assert!(desk.ground.blocks.is_empty());
}

/// The main loop could not rebuild the values this time; another start may.
#[test]
fn new_code_the_values_do_not_fit_goes_in_at_the_next_start() {
    let (code, bytes) = live_code(0x1000_0000, own_digest());
    let (mut desk, .., mut live, now) = with_new_code(&bytes);
    desk.ground.refuses = Some("値 300 が新しい幅に入りません");
    settle(&mut live, &mut desk, now);
    assert_eq!(
        desk.said(),
        "デスクトップ本体 2.0 を入れられませんでした: 値 300 が新しい幅に入りません"
    );
    assert_eq!(desk.ground.runs, (0, None));
    assert!(desk.ground.blocks.is_empty());
    settle(&mut live, &mut desk, now + LOOK_MS);
    assert_eq!(desk.said(), "", "it is not tried again in this run");
    // The view keeps saying so, not only the line of what happened.
    let refused = State::Refused {
        runs: "起動した版".into(),
        why: "値 300 が新しい幅に入りません".into(),
    };
    let board = live.board(&mut desk);
    let state = |board: &update_board::ShellUpdatesV1| {
        board.packages.iter().any(|one| one.state == refused)
    };
    assert!(state(&board), "{board:?}");
    let mut live = start_again(&mut desk);
    settle(&mut live, &mut desk, 1_000);
    assert_eq!(desk.ground.runs, (code.entry, Some(3)));
    assert_eq!(desk.said(), "");
}

#[test]
fn new_code_whose_shapes_cannot_be_reached_from_here_is_not_tried() {
    let (_, bytes) = live_code_with(0x1000_0000, own_digest(), 3);
    let (mut desk, .., mut live, now) = with_new_code(&bytes);
    settle(&mut live, &mut desk, now);
    let said = desk.said();
    assert!(said.contains("組み替えられない"), "{said}");
    assert_eq!(desk.ground.runs, (0, None));
    assert!(desk.ground.blocks.is_empty() && desk.ground.settled.is_empty());
}

/// Nothing tells of a version that hangs or takes the machine with it but
/// the note on the disk.
#[test]
fn new_code_that_never_came_back_is_not_tried_at_the_next_start() {
    let (code, bytes) = live_code(0x1000_0000, own_digest());
    let (mut desk, .., mut live, now) = with_new_code(&bytes);
    settle(&mut live, &mut desk, now);
    assert_eq!(desk.ground.runs, (code.entry, Some(3)));

    let mut live = start_again(&mut desk);
    settle(&mut live, &mut desk, 1_000);
    settle(&mut live, &mut desk, 1_000 + LOOK_MS);
    assert_eq!(desk.ground.runs, (0, None));
    assert!(desk.ground.blocks.is_empty());
    assert_eq!(
        desk.said(),
        "デスクトップ本体 2.0 を試している間に止まったので、前の版で起動し直しました"
    );
    let (_, out) = update(&mut live, &mut desk, &[]);
    assert!(
        out.contains("前に試したとき、終わらないうちに止まった"),
        "{out}"
    );
    let mut live = start_again(&mut desk);
    settle(&mut live, &mut desk, 1_000);
    assert_eq!((desk.ground.runs, desk.said().as_str()), ((0, None), ""));
}

/// Turning the machine off soon after a start says nothing against a version
/// that passed before.
#[test]
fn new_code_that_passed_goes_on_after_any_number_of_short_starts() {
    let (code, bytes) = live_code(0x1000_0000, own_digest());
    let (mut desk, .., mut live, now) = with_new_code(&bytes);
    settle(&mut live, &mut desk, now);
    live.step(now + TRIAL_MS, &mut desk);
    settle(&mut live, &mut desk, now + TRIAL_MS);
    for _ in 0..3 {
        let mut live = start_again(&mut desk);
        settle(&mut live, &mut desk, 1_000);
        assert_eq!(desk.ground.runs, (code.entry, Some(3)));
        assert_eq!(desk.said(), "");
    }
}

#[test]
fn new_code_for_another_desktop_or_with_other_bytes_stays_out() {
    let (_, bytes) = live_code(0x1000_0000, [7; 32]);
    let (mut desk, .., mut live, now) = with_new_code(&bytes);
    settle(&mut live, &mut desk, now);
    assert!(
        desk.said()
            .contains("いま起動している版のために作られたものではない")
    );
    assert_eq!(desk.ground.runs, (0, None));
    assert!(desk.ground.blocks.is_empty() && desk.ground.settled.is_empty());

    // Made for an image that was larger: nothing is read past the end of this.
    let (mut code, mut bytes) = live_code(0x1000_0000, own_digest());
    code.base[1].1 = OWN + OWN_BYTES + 0x1000 - code.base[1].0;
    let head = code.encode().unwrap();
    bytes[..head.len()].copy_from_slice(&head);
    let (mut desk, .., mut live, now) = with_new_code(&bytes);
    settle(&mut live, &mut desk, now);
    assert!(
        desk.said()
            .contains("いま起動している版のために作られたものではない")
    );
    assert_eq!(desk.ground.runs, (0, None));

    let (_, bytes) = live_code(0x1000_0000, own_digest());
    let (mut desk, .., mut live, now) = with_new_code(&bytes);
    // The disk changes under the signed name.
    let at = desk
        .disk
        .bytes
        .windows(64)
        .position(|part| part == &bytes[200_000..200_064])
        .unwrap();
    desk.disk.bytes[at] ^= 1;
    settle(&mut live, &mut desk, now);
    assert!(desk.said().contains("署名された物と違う"));
    assert_eq!(desk.ground.runs, (0, None));
    assert!(desk.ground.blocks.is_empty() && desk.ground.settled.is_empty());
}

/// The Kernel is handed the file as it is, after the desktop's own trial.
#[test]
fn the_kernel_goes_on_with_new_code_after_the_desktop_and_back() {
    let (code, bytes) = live_code(0x1000_0000, own_digest());
    let file: Vec<u8> = (0..700_000u32).map(|n| (n % 239) as u8).collect();
    let (mut desk, .., mut live, now) = with_new(&[(Part::Desktop, &bytes), (Part::Kernel, &file)]);
    settle(&mut live, &mut desk, now);
    assert_eq!(desk.ground.runs.0, code.entry);
    assert!(desk.kernel.file.is_empty(), "one at a time");
    desk.said();
    live.step(now + TRIAL_MS, &mut desk);
    settle(&mut live, &mut desk, now + TRIAL_MS);
    assert!(desk.kernel.file == file && desk.kernel.runs == 0x5f00_0000);
    assert_eq!(
        desk.said(),
        "カーネルを 2.0 に替えました。開いている物はそのままです"
    );
    let (_, out) = update(&mut live, &mut desk, &[]);
    assert!(out.contains("kagiroi-kernel 2.0  試している\n"), "{out}");
    live.step(now + 2 * TRIAL_MS, &mut desk);
    let (_, out) = update(&mut live, &mut desk, &[]);
    assert!(out.contains("kagiroi-kernel 2.0  動いている"), "{out}");
    assert_eq!(update(&mut live, &mut desk, &["undo"]).0, Ok(()));
    settle(&mut live, &mut desk, now + 3 * TRIAL_MS);
    assert_eq!((desk.kernel.runs, desk.ground.runs), (0, (0, None)));
}

#[test]
fn a_kernel_that_took_the_machine_with_it_is_not_tried_again() {
    let file = vec![7; 9_000];
    let (mut desk, .., mut live, now) = with_new(&[(Part::Kernel, &file)]);
    settle(&mut live, &mut desk, now);
    assert_eq!(desk.kernel.runs, 0x5f00_0000);
    // The disk says that it is tried, so the machine may start by itself.
    assert!(desk.kernel.again);
    let mut live = start_again(&mut desk);
    settle(&mut live, &mut desk, 1_000);
    settle(&mut live, &mut desk, 1_000 + LOOK_MS);
    assert!(desk.kernel.file.is_empty() && desk.kernel.runs == 0);
    assert_eq!(
        desk.said(),
        "カーネル 2.0 を試している間に止まったので、前の版で起動し直しました"
    );

    // One that passed may fall at each start as well: until it has passed
    // there too, the machine stays as it is.
    let (mut desk, .., mut live, now) = with_new(&[(Part::Kernel, &file)]);
    settle(&mut live, &mut desk, now);
    live.step(now + TRIAL_MS, &mut desk);
    settle(&mut live, &mut desk, now + TRIAL_MS);
    let mut live = start_again(&mut desk);
    desk.kernel = FakeKernel::default();
    settle(&mut live, &mut desk, 1_000);
    settle(&mut live, &mut desk, 1_000 + LOOK_MS);
    assert!(desk.kernel.runs == 0x5f00_0000 && !desk.kernel.again);
    live.step(1_000 + LOOK_MS + 2 * TRIAL_MS, &mut desk);
    assert!(desk.kernel.again);
    desk.said();

    // One the Kernel does not take is told of, and one it could not enter.
    let (mut desk, .., mut live, now) = with_new(&[(Part::Kernel, &file)]);
    desk.kernel.refuses = Some("鍵が違う");
    settle(&mut live, &mut desk, now);
    assert_eq!(desk.said(), "カーネル 2.0 を入れられませんでした: 鍵が違う");
    assert_eq!(desk.kernel.runs, 0);
    let (mut desk, .., mut live, now) = with_new(&[(Part::Kernel, &file)]);
    desk.kernel.stays = Some("カーネルが受け取らない（5）");
    settle(&mut live, &mut desk, now);
    assert_eq!(
        desk.said(),
        "カーネル 2.0 を入れられませんでした: カーネルが受け取らない（5）"
    );
    assert_eq!(desk.kernel.runs, 0);
}

#[test]
fn the_running_desktop_follows_updates_undo_and_a_lost_supervisor() {
    let (mut desk, mut image, system, first) = live_store();
    let mut live = Live::new();
    let mut now = 1_000;
    let mut look = |live: &mut Live, desk: &mut FakeDesk| {
        live.step(now, desk); // looks at the store
        live.step(now + 1, desk); // hands on what came of it
        now += LOOK_MS;
    };

    // The servers of the generation start by themselves.
    look(&mut live, &mut desk);
    assert_eq!(
        desk.started,
        ["/opt/kagiroi/pkg/kagiroi-live-swap/bin/kagiroi-live-swap.py"]
    );
    let asked = desk.requests();
    assert_eq!(
        asked[0],
        "{\"op\":\"keep\",\"services\":[\"clock\",\"kagiroi-live-swap\"]}"
    );
    assert!(
        asked[1]
            .starts_with("{\"op\":\"deploy-limited\",\"service\":\"clock\",\"version\":\"1.0\"")
    );
    // It asks for no files: a folder of its own is all it is to reach.
    assert!(asked[1].contains("\"limits\":\"127/clock\","));
    assert!(
        asked[1].contains("\"files\":{\"bin/clock.py\":\""),
        "{}",
        asked[1]
    );
    assert!(asked[1].contains("\"store\":{\"profile\":\"user\",\"generation\":1,"));
    assert_eq!(asked.len(), 3);
    desk.events.push("started clock - 1.0 - deployed".into());
    // Nothing changed: three small reads, nothing asked again.
    look(&mut live, &mut desk);
    let reads = desk.disk.reads;
    look(&mut live, &mut desk);
    assert_eq!(desk.disk.reads - reads, 3);
    assert_eq!((desk.fed.as_str(), desk.started.len()), ("", 1));

    // The host puts 1.1 behind the image: said, not applied.
    stage(&mut desk, &mut image, &first, &system, |image| {
        vec![image.server("clock", "1.1")]
    });
    look(&mut live, &mut desk);
    assert_eq!(desk.said(), "更新が届きました: clock 1.0 → 1.1");
    look(&mut live, &mut desk);
    assert_eq!(
        (desk.said().as_str(), desk.fed.as_str()),
        ("", ""),
        "said once"
    );
    let (_, out) = update(&mut live, &mut desk, &[]);
    assert!(
        out.contains("clock 1.0 → 1.1  動かしたまま入れ替わる"),
        "{out}"
    );
    assert!(out.contains("clock 1.0  動いている"), "{out}");

    let (result, out) = update(&mut live, &mut desk, &["apply"]);
    assert_eq!(result, Ok(()), "{out}");
    look(&mut live, &mut desk);
    assert!(desk.requests()[1].contains("\"version\":\"1.1\""));
    desk.events.push("started clock - 1.1 - live_swap".into());
    look(&mut live, &mut desk);
    let (_, out) = update(&mut live, &mut desk, &[]);
    assert!(out.contains("clock 1.1  試している"), "{out}");
    desk.events.push("applied clock 1.0 1.1 41 unknown".into());
    look(&mut live, &mut desk);
    assert_eq!(
        desk.said(),
        "clock を 1.1 に更新しました（動かしたまま替えました。止まったのは 41 ミリ秒）"
    );

    // One step back, and the supervisor is told of that too.
    assert_eq!(update(&mut live, &mut desk, &["undo"]).0, Ok(()));
    look(&mut live, &mut desk);
    assert!(desk.requests()[1].contains("\"version\":\"1.0\""));
    let (_, out) = update(&mut live, &mut desk, &[]);
    assert!(out.contains("届いている更新はありません"), "{out}");
    assert!(
        out.contains("14:02 一つ前に戻した: clock 1.1 → 1.0"),
        "{out}"
    );
    // The swap stands there once.
    assert!(
        out.contains("14:02 clock 1.0 → 1.1  動かしたまま（止まったのは 41 ミリ秒）"),
        "{out}"
    );
    assert_eq!(out.matches("1.0 → 1.1").count(), 1, "{out}");
    // A version that failed says why in words.
    desk.events
        .push("rolled_back clock 1.1 1.0 - no_health_within_20.0s".into());
    look(&mut live, &mut desk);
    assert_eq!(
        desk.said(),
        "clock 1.1 はうまく動かなかったので、1.0 に戻しました（20 秒待っても、正常に動いた知らせが無い）"
    );
    assert!(matches!(
        update(&mut live, &mut desk, &["undo"]).0,
        Err(Refusal::Coded {
            code: "PKG_GUEST_NO_PREVIOUS",
            ..
        })
    ));

    // The supervisor is lost: started again and told everything again.
    desk.runs = false;
    for _ in 0..4 {
        look(&mut live, &mut desk);
    }
    assert_eq!(desk.started.len(), 2);
    assert_eq!(desk.requests().len(), 3);
    let (_, out) = update(&mut live, &mut desk, &[]);
    let told = "監督が止まっていたので起動し直した";
    assert_eq!(out.matches(told).count(), 1, "{out}");
    // The service went on from what it had saved: in the list, no notice.
    desk.said();
    desk.events.push("started clock - 1.0 - resumed".into());
    look(&mut live, &mut desk);
    assert_eq!(desk.said(), "");
    let (_, out) = update(&mut live, &mut desk, &[]);
    assert!(out.contains("clock 1.0 を前の続きから動かした"), "{out}");
    assert!(out.contains("clock 1.0  動いている"), "{out}");

    // A part of the system changes: that is what one step back undoes then.
    let supervisor = system.packages[0].clone();
    stage(&mut desk, &mut image, &system, &first, |image| {
        vec![supervisor, image.server("net", "7")]
    });
    look(&mut live, &mut desk);
    assert_eq!(update(&mut live, &mut desk, &["apply"]).0, Ok(()));
    look(&mut live, &mut desk);
    assert!(
        desk.requests()
            .iter()
            .any(|r| r.contains("\"service\":\"net\""))
    );
    let (result, out) = update(&mut live, &mut desk, &["undo"]);
    assert_eq!(result, Ok(()));
    assert!(out.contains("net 7 を外す"), "{out}");
    look(&mut live, &mut desk);
    assert!(!desk.requests()[0].contains("net"));
}

#[test]
fn a_supervisor_without_limits_starts_no_service_and_its_successor_is_told_again() {
    let (mut desk, _image, _system, _first) = live_store();
    let mut live = Live::new();
    let mut now = 1_000;
    let mut look = |live: &mut Live, desk: &mut FakeDesk| {
        live.step(now, desk);
        live.step(now + 1, desk);
        now += LOOK_MS;
    };
    look(&mut live, &mut desk);
    let first = desk.requests();
    assert!(first[2].starts_with("{\"op\":\"deploy\",\"service\":\"kagiroi-live-swap\""));
    assert!(!first[2].contains("limits"));

    // It knows no such request, whatever its number of services.
    for _ in 0..2 {
        desk.events
            .push("refused kagiroi-live-swap - - - LIVE_SWAP_BAD_REQUEST".into());
    }
    look(&mut live, &mut desk);
    let told = "サービスの監督が古く、触れてよいファイルを絞れないので、サービスを新しく動かさない";
    assert_eq!(
        desk.said(),
        "サービスを新しく動かせません。サービスの監督が古く、触れてよいファイルを絞れません"
    );
    let (_, out) = update(&mut live, &mut desk, &[]);
    assert_eq!(out.matches(told).count(), 1, "{out}");
    assert!(!out.contains("clock 1.0  動いている"), "{out}");
    assert_eq!(desk.requests(), Vec::<String>::new());

    // The next one takes over: everything is for it again.
    desk.events
        .push("supervisor_applied kagiroi-live-swap 0.1.0 0.2.0 - unknown".into());
    look(&mut live, &mut desk);
    look(&mut live, &mut desk);
    assert_eq!(desk.requests(), first);
    look(&mut live, &mut desk);
    assert_eq!(desk.requests(), Vec::<String>::new());
}

#[test]
fn a_notices_button_lets_in_what_the_notice_told_of_and_nothing_else() {
    let (mut desk, mut image, system, first) = live_store();
    let mut live = Live::new();
    live.step(0, &mut desk);
    live.step(1, &mut desk);
    desk.fed.clear();
    stage(&mut desk, &mut image, &first, &system, |image| {
        vec![image.server("clock", "1.1")]
    });
    live.step(LOOK_MS, &mut desk);
    let Leads::Apply(old) = desk.leads else {
        panic!("{:?}", desk.leads)
    };
    // Another one takes its place before the button is pressed.
    stage(&mut desk, &mut image, &first, &system, |image| {
        vec![image.server("clock", "1.2")]
    });
    live.step(2 * LOOK_MS, &mut desk);
    let Leads::Apply(new) = desk.leads else {
        panic!("{:?}", desk.leads)
    };
    desk.said();
    live.asked(Ask::Apply(old));
    live.step(2 * LOOK_MS + 1, &mut desk);
    assert_eq!(desk.leads, Leads::Look);
    assert!(desk.said().starts_with("その更新はもう待っていません"));
    live.step(3 * LOOK_MS, &mut desk);
    assert_eq!(desk.fed, "", "nothing went in");

    // Pressed while another request has the disk: it goes in after that.
    desk.busy = true;
    live.asked(Ask::Apply(new));
    live.step(3 * LOOK_MS + 1, &mut desk);
    assert_eq!((desk.said().as_str(), live.hurries(false)), ("", true));
    assert_eq!(
        live.next_look(3 * LOOK_MS + 1),
        Some(3 * LOOK_MS + 11),
        "soon"
    );
    desk.busy = false;
    live.step(3 * LOOK_MS + 2, &mut desk);
    live.step(3 * LOOK_MS + 3, &mut desk);
    live.step(3 * LOOK_MS + 4, &mut desk);
    assert!(desk.requests()[1].contains("\"version\":\"1.2\""));
    assert_eq!(desk.said(), "", "a swap is told when it is done");
    live.asked(Ask::Apply(new));
    live.step(3 * LOOK_MS + 5, &mut desk);
    assert!(desk.said().starts_with("その更新はもう待っていません"));
}

#[test]
fn a_standing_word_lets_updates_in_but_not_wider_rights_or_a_version_that_failed() {
    let (mut desk, mut image, system, first) = live_store();
    let mut live = Live::new();
    live.step(0, &mut desk);
    live.step(1, &mut desk);
    desk.fed.clear();
    stage(&mut desk, &mut image, &first, &system, |image| {
        vec![image.server("clock", "1.1")]
    });
    live.step(LOOK_MS, &mut desk);
    assert!(desk.said().starts_with("更新が届きました"));
    // What waited goes in as soon as the word is given.
    let (_, out) = update(&mut live, &mut desk, &["auto", "on"]);
    assert!(out.contains("確認なしで入れます"), "{out}");
    live.step(LOOK_MS + 1, &mut desk);
    live.step(LOOK_MS + 2, &mut desk);
    live.step(LOOK_MS + 3, &mut desk);
    assert!(desk.requests()[1].contains("\"version\":\"1.1\""));

    // It fails its trial: the store marks it (`pkg_rollback.rs`) and goes back.
    let request = pkg::rollback::parse_request(
        "rollback clock 1.1 1.0 user 2 0a1b2c3d 7 1770000000000 closed",
    )
    .unwrap();
    pkg::rollback::apply(&request, &mut desk.disk).unwrap();
    live.step(3 * LOOK_MS, &mut desk);
    live.step(3 * LOOK_MS + 1, &mut desk);
    assert!(desk.requests()[1].contains("\"version\":\"1.0\""));

    // The host offers the very same version again: a person decides.
    desk.said();
    stage(&mut desk, &mut image, &first, &system, |image| {
        vec![image.server("clock", "1.1")]
    });
    live.step(5 * LOOK_MS, &mut desk);
    assert!(desk.said().starts_with("更新が届きました: clock 1.0 → 1.1"));

    // Nor does it take anything away.
    stage(&mut desk, &mut image, &first, &system, |_| Vec::new());
    live.step(7 * LOOK_MS, &mut desk);
    assert!(
        desk.said()
            .starts_with("更新が届きました: clock 1.0 を外す")
    );
    assert_eq!(desk.leads, Leads::Look, "looked at first");
    let (result, out) = update(&mut live, &mut desk, &["apply"]);
    assert_eq!(result, Ok(()));
    assert!(out.contains("clock 1.0 を外す"), "{out}");

    // So does a person for a new program that asks for rights.
    let (mut desk, mut image, system, first) = live_store();
    let mut live = Live::new();
    live.asked(Ask::Auto(true)); // the switch of the updates view
    let clock = first.packages[0].clone();
    stage(&mut desk, &mut image, &first, &system, |image| {
        let (id, manifest) = image.tool("1.0", b"KEX-one"); // writes the work folder
        vec![
            clock.clone(),
            GenerationPackage {
                name: manifest.name,
                version: manifest.version,
                kind: PackageKind::Kex,
                id,
            },
        ]
    });
    live.step(0, &mut desk);
    assert!(
        desk.said()
            .starts_with("更新が届きました: tool 1.0（新しい）")
    );
    assert_eq!(desk.leads, Leads::Look);
    assert!(live.board(&mut desk).auto);

    // What is new in a version comes with its notice, and in the view.
    live.asked(Ask::Auto(false));
    stage(&mut desk, &mut image, &first, &system, |image| {
        vec![clock, app(image, "memo", "1.0", "Memo")]
    });
    live.step(LOOK_MS, &mut desk);
    live.step(LOOK_MS + 1, &mut desk);
    assert_eq!(
        desk.said(),
        "更新が届きました: Memo 1.0（新しい）（new in 1.0）"
    );
    let waiting = live.board(&mut desk).waiting.expect("it waits");
    assert_eq!(waiting.changes[0].news.as_deref(), Some("new in 1.0"));
    let (_, said) = update(&mut live, &mut desk, &[]);
    assert!(said.contains("    変わったこと: new in 1.0\n"), "{said}");
}

#[test]
fn the_view_shows_what_the_mac_makes_and_why_it_could_not() {
    use kagiroi_pkg_format::host_note::{HostNote, HostWork, place};
    use kagiroi_pkg_format::image_read::check_slot_update;
    // As `kagiroi-pkg image note`.
    let tell = |desk: &mut FakeDesk, note: Option<(HostWork, &str, &str, u32)>| {
        let region = &desk.disk.bytes[BASE..];
        let slots = [0, 1].map(|slot| &region[slot * BLOCK..][..BLOCK]);
        let current = slots
            .iter()
            .filter_map(|bytes| Superblock::decode(bytes).ok());
        let current = current.max_by_key(|found| found.sequence).unwrap();
        let behind = &region[current.used_blocks as usize * BLOCK..][..BLOCK];
        let staged = check_slot_update(&current, behind).ok();
        let at = BASE + place(&current, staged.as_ref()) as usize;
        let block = note.map_or(vec![0; BLOCK], |(work, package, text, beat)| {
            let note = HostNote {
                work,
                package: package.into(),
                text: text.into(),
                beat,
                usual_secs: 12,
            };
            note.encode().unwrap()
        });
        desk.disk.bytes[at..at + BLOCK].copy_from_slice(&block);
    };
    let (mut desk, mut image, system, first) = live_store();
    let mut live = Live::new();
    live.step(0, &mut desk);
    let look = |desk: &mut FakeDesk, live: &mut Live, now: u64| {
        live.step(now, desk);
        live.board(desk).mac
    };
    assert_eq!(look(&mut desk, &mut live, LOOK_MS), None);

    // While it is made, the time runs from when it was first heard of.
    let making = |beat| Some((HostWork::Making, "kagiroi-desktop", "src/a.rs", beat));
    tell(&mut desk, making(0));
    let mac = look(&mut desk, &mut live, 2 * LOOK_MS).unwrap();
    assert_eq!(
        (mac.storey, &*mac.name, mac.since_ms, &*mac.text),
        (
            Storey::Desktop,
            "デスクトップ本体",
            Some(2 * LOOK_MS),
            "src/a.rs"
        )
    );
    assert_eq!(mac.usual_ms, 12_000);
    tell(&mut desk, making(1));
    let mac = look(&mut desk, &mut live, 5 * LOOK_MS).unwrap();
    assert_eq!(mac.since_ms, Some(2 * LOOK_MS));
    // Nothing more is heard: the tool is gone.
    assert!(look(&mut desk, &mut live, 6 * LOOK_MS).is_some());
    assert_eq!(look(&mut desk, &mut live, 20 * LOOK_MS), None);

    // It could not be made. Told once, and shown until the next try.
    desk.notices.clear();
    let failed = Some((HostWork::Failed, "clock", "no version", 0));
    tell(&mut desk, failed);
    for turn in 21..60 {
        let mac = look(&mut desk, &mut live, turn * LOOK_MS).unwrap();
        assert_eq!(
            (mac.storey, mac.since_ms, &*mac.text),
            (Storey::Services, None, "no version")
        );
    }
    assert_eq!(desk.notices.len(), 1);
    assert!(desk.notices[0].1.contains("clock"));

    // An update that waits does not cover it.
    stage(&mut desk, &mut image, &first, &system, |image| {
        vec![image.server("clock", "1.1")]
    });
    tell(&mut desk, making(0));
    let mac = look(&mut desk, &mut live, 60 * LOOK_MS).unwrap();
    assert!(mac.since_ms.is_some() && live.waits());
    tell(&mut desk, None);
    assert_eq!(look(&mut desk, &mut live, 61 * LOOK_MS), None);
    assert!(live.waits());
}

#[test]
fn the_view_shows_what_waits_what_runs_and_where_it_can_go_back_to() {
    let (mut desk, mut image, system, first) = live_store();
    let mut live = Live::new();
    assert!(!live.board(&mut desk).store, "nothing was looked at yet");
    live.step(0, &mut desk);
    live.step(1, &mut desk);
    desk.events.push("started clock - 1.0 - deploy".into());
    live.step(2, &mut desk);
    let board = live.board(&mut desk);
    let states = |board: &update_board::ShellUpdatesV1| -> Vec<(Storey, String, String, State)> {
        board
            .packages
            .iter()
            .map(|p| (p.storey, p.name.clone(), p.version.clone(), p.state.clone()))
            .collect()
    };
    let row = |storey, name: &str, version: &str, state| {
        (storey, name.to_string(), version.to_string(), state)
    };
    // The desktop and the Kernel are there without a package.
    let rest = [
        row(Storey::Services, "サービスの監督", "0.1.0", State::Runs),
        row(
            Storey::Desktop,
            "デスクトップ本体",
            "起動した版",
            State::Runs,
        ),
        row(Storey::Kernel, "カーネル", "起動した版", State::Runs),
    ];
    let clock = row(Storey::Services, "clock", "1.0", State::Runs);
    assert_eq!(states(&board), [&[clock][..], &rest].concat());
    assert!(board.waiting.is_none() && !board.undo && !live.waits());

    // An update with a new version, a program with a window that asks for
    // rights, and one for the terminal.
    let mut tool = None;
    stage(&mut desk, &mut image, &first, &system, |image| {
        let bare = TOOL.replace("\"kex\"", "\"elf\"");
        let elf = bare.replace("[caps]\n", "[caps]\ndisplay = true\n");
        let (id, manifest) = image.tool_from(&elf, b"#!/bin/sh");
        tool = Some(id);
        let bare = bare.replace("name = \"tool\"", "name = \"typed\"");
        let (typed, _) = image.tool_from(&bare, b"#!/bin/sh");
        vec![
            image.server("clock", "1.1"),
            GenerationPackage {
                name: "typed".into(),
                version: manifest.version.clone(),
                kind: PackageKind::Elf,
                id: typed,
            },
            GenerationPackage {
                name: manifest.name,
                version: manifest.version,
                kind: PackageKind::Elf,
                id,
            },
        ]
    });
    live.step(LOOK_MS, &mut desk);
    let board = live.board(&mut desk);
    let waiting = board.waiting.clone().unwrap();
    let changes: Vec<_> = waiting
        .changes
        .iter()
        .map(|c| {
            (
                c.storey,
                &*c.name,
                c.from.as_deref(),
                c.to.as_deref(),
                c.way,
            )
        })
        .collect();
    assert_eq!(
        changes,
        [
            (
                Storey::Services,
                "clock",
                Some("1.0"),
                Some("1.1"),
                Way::InPlace
            ),
            (Storey::Programs, "tool", None, Some("1.0"), Way::NextOpen),
            (Storey::Programs, "typed", None, Some("1.0"), Way::NextOpen),
        ]
    );
    assert_eq!(
        waiting.cautions,
        [
            "tool が使う物: 画面、作業フォルダー（読み書き）",
            "typed が使う物: 作業フォルダー（読み書き）"
        ]
    );
    assert!(waiting.untested && live.waits());

    // The view named what it asks for, so its button is enough.
    live.asked(Ask::Apply(waiting.mark.unwrap()));
    assert!(live.board(&mut desk).working);
    live.step(LOOK_MS + 1, &mut desk);
    live.step(LOOK_MS + 2, &mut desk);
    let board = live.board(&mut desk);
    assert!(board.waiting.is_none() && board.undo && !board.working && !live.waits());
    // The search offers the one with a window with the next look, without a
    // view being open.
    live.step(2 * LOOK_MS, &mut desk);
    let offered = vec![("tool".to_string(), "pkg run tool".to_string())];
    assert_eq!(desk.programs, (2, offered));
    let opens: Vec<_> = board
        .packages
        .iter()
        .filter_map(|p| p.opens.clone())
        .collect();
    assert_eq!(
        opens,
        ["pkg run tool"],
        "a service is not opened, and a command is typed"
    );
    // Programs and services are held to the places they asked for.
    let reach = |storey| {
        let package = board.packages.iter().find(|p| p.storey == storey);
        package.expect("a package there").reach
    };
    assert_eq!(
        reach(Storey::Programs),
        Some([Reach::Hidden, Reach::Change, Reach::Hidden])
    );
    assert_eq!(reach(Storey::Services), Some([Reach::Hidden; 3]));
    let moments = |board: &update_board::ShellUpdatesV1| -> Vec<(u64, bool, bool, String, String)> {
        board
            .moments
            .iter()
            .filter(|m| m.own)
            .map(|m| {
                (
                    m.number,
                    m.now,
                    m.failed,
                    m.brought.clone(),
                    m.turns.join("、"),
                )
            })
            .collect()
    };
    let all = "clock 1.1、tool 1.0、typed 1.0".to_string();
    let back = "clock 1.1 → 1.0、tool 1.0 を外す、typed 1.0 を外す".to_string();
    assert_eq!(
        moments(&board),
        [
            (1, false, false, String::new(), back.clone()),
            (2, true, false, all.clone(), String::new()),
        ]
    );
    // The new version is on trial and the old one named while it still runs.
    assert_eq!(board.packages[0].state, State::Other("1.0".into()));
    desk.events.push("started clock 1.0 1.1 - live_swap".into());
    live.step(LOOK_MS + 3, &mut desk);
    assert_eq!(live.board(&mut desk).packages[0].state, State::Trial(0));

    // It fails. With the program that came along the generation stays, and
    // the moment that brought them says so.
    let request = pkg::rollback::parse_request(
        "rollback clock 1.1 1.0 user 2 0a1b2c3d 7 1770000000000 closed",
    )
    .unwrap();
    pkg::rollback::apply(&request, &mut desk.disk).unwrap();
    live.step(3 * LOOK_MS, &mut desk);
    assert_eq!(
        moments(&live.board(&mut desk)),
        [
            (1, false, false, String::new(), back.clone()),
            (2, true, true, all.clone(), String::new()),
        ]
    );

    // A person goes back to the first one, forth, and one step back again.
    desk.said();
    live.asked(Ask::Go(Profile::User, 1));
    live.step(3 * LOOK_MS + 1, &mut desk);
    assert_eq!(desk.said(), format!("選んだ時点に戻しました: {back}"));
    live.step(3 * LOOK_MS + 2, &mut desk);
    let forth = "clock 1.0 → 1.1、tool 1.0 を入れる、typed 1.0 を入れる".to_string();
    assert_eq!(
        moments(&live.board(&mut desk)),
        [
            (1, true, false, String::new(), String::new()),
            (2, false, true, all, forth.clone()),
        ]
    );
    live.asked(Ask::Go(Profile::User, 2));
    live.step(3 * LOOK_MS + 3, &mut desk);
    assert_eq!(desk.said(), format!("選んだ時点に進めました: {forth}"));
    live.step(3 * LOOK_MS + 4, &mut desk);
    live.asked(Ask::Undo);
    live.step(3 * LOOK_MS + 5, &mut desk);
    assert_eq!(desk.said(), format!("一つ前に戻しました: {back}"));
    live.step(3 * LOOK_MS + 6, &mut desk);
    let board = live.board(&mut desk);
    assert!(board.moments[0].now);
    assert!(
        board.past[0].contains("一つ前に戻した"),
        "newest first: {:?}",
        board.past
    );
    // With nothing before it there is nothing to go back to.
    live.asked(Ask::Undo);
    live.step(3 * LOOK_MS + 7, &mut desk);
    // The card tells nobody to type something.
    assert_eq!(
        desk.said(),
        "一つ前に戻せませんでした: 戻す前の状態がありません"
    );
}

/// The picture of a package that brings one.
const ICON: &[u8] = include_bytes!("../../../apps/shelf/memo/share/icon.png");

/// A program of Linux as the shelf holds it; Sums brings a picture.
fn app(image: &mut Image, name: &str, version: &str, about: &str) -> GenerationPackage {
    let icon = match name {
        "sums" => "icon = \"share/icon.png\"\n",
        _ => "",
    };
    let text = format!(
        "format = \"kagiroi-package-v1\"\nname = \"{name}\"\nversion = \"{version}\"\nkind = \"elf\"\narch = \"aarch64\"\nruntime = \"linux\"\napply = \"next-launch\"\nlayout = \"prefix\"\nabout = \"{about}\"\nnews = \"new in {version}\"\n\n[source]\ntype = \"local-dev\"\n\n[[entry]]\npath = \"bin/tool.kex\"\napp = \"{about}\"\ncommand = \"{name}\"\n{icon}\n[caps]\ndisplay = true\n"
    );
    let (id, manifest) = image.tool_from(&text, format!("{name} {version}").as_bytes());
    GenerationPackage {
        name: manifest.name,
        version: manifest.version,
        kind: PackageKind::Elf,
        id,
    }
}

#[test]
fn what_is_chosen_from_the_shelf_goes_in_and_an_update_goes_on_waiting() {
    use update_board::ShellShelfStandV1 as Stand;
    let mut image = Image::new();
    let supervisor = image.server("kagiroi-live-swap", "0.1.0");
    let clock = image.server("clock", "1.0");
    let old = app(&mut image, "memo", "1.0", "Memo");
    let memo = app(&mut image, "memo", "1.1", "Memo");
    let sums = app(&mut image, "sums", "1.0", "Sums");
    let system = image.generation(Profile::System, 1, None, vec![supervisor]);
    let user = image.generation(Profile::User, 1, None, vec![clock, old]);
    let _ = image.generation(Profile::Shelf, 1, None, Vec::new());
    let _ = image.generation(Profile::Shelf, 2, None, vec![memo, sums]);
    let superblock = image.seal(1, &system, &user);
    image.bytes[..BLOCK].copy_from_slice(&superblock.encode().unwrap());
    let mut desk = FakeDesk::new(disk_with(&image.bytes));
    let mut live = Live::new();
    let mut now = 0;
    let mut settle = |live: &mut Live, desk: &mut FakeDesk| {
        now += LOOK_MS;
        for ms in 0..4 {
            live.step(now + ms, desk);
        }
    };
    settle(&mut live, &mut desk);
    let stands = |live: &mut Live, desk: &mut FakeDesk| -> Vec<(String, String, Stand)> {
        let shelf = live.board(desk).shelf.into_iter();
        shelf
            .map(|one| (one.name, one.version, one.stands))
            .collect()
    };
    let shelf = live.board(&mut desk).shelf;
    assert_eq!(shelf[0].uses, ["画面"]);
    // One shows the picture it brings, the other the sign of its name.
    let brought = update_picture::shell_picture(ICON).unwrap();
    assert!(shelf[1].picture == brought);
    assert!(shelf[0].picture == update_picture::shell_emblem("Memo"));
    assert_eq!(
        (&*shelf[1].about, shelf[1].stands.clone()),
        ("Sums", Stand::Offered)
    );
    assert_eq!(shelf[1].opens.as_deref(), Some("pkg run sums"));
    assert_eq!(shelf[0].news.as_deref(), Some("new in 1.1"));
    let Stand::Other {
        version,
        mark,
        newer,
    } = shelf[0].stands.clone()
    else {
        panic!("{shelf:?}")
    };
    assert_eq!((&*version, newer), ("1.0", true));
    assert_ne!(mark, shelf[0].mark);

    // An update of the service arrives and waits.
    desk.said();
    stage(&mut desk, &mut image, &user, &system, |image| {
        let clock = image.server("clock", "1.1");
        vec![clock, user.packages[1].clone()]
    });
    settle(&mut live, &mut desk);
    assert!(desk.said().starts_with("更新が届きました: clock 1.0 → 1.1"));
    let Leads::Apply(told) = desk.leads else {
        panic!("{:?}", desk.leads)
    };

    // One press each, and what is chosen is in use at once.
    live.asked(Ask::Put(shelf[1].mark));
    settle(&mut live, &mut desk);
    assert_eq!(desk.said(), "Sums 1.0 を入れました");
    live.asked(Ask::Put(shelf[0].mark));
    settle(&mut live, &mut desk);
    assert_eq!(desk.said(), "Memo を 1.0 から 1.1 にしました");
    let in_use = |one: &(String, String, Stand)| matches!(one.2, Stand::InUse(_));
    assert!(stands(&mut live, &mut desk).iter().all(in_use));
    let offered =
        ["Memo", "Sums"].map(|name| (name.into(), format!("pkg run {}", name.to_lowercase())));
    assert_eq!(desk.programs.1, offered);
    // Pressed twice, it is not made twice.
    live.asked(Ask::Put(shelf[1].mark));
    settle(&mut live, &mut desk);
    assert!(desk.said().contains("もう入っている"));

    // The update waits still, was not told of again, and brings only its own.
    let waiting = live.board(&mut desk).waiting.unwrap();
    assert_eq!(waiting.changes.len(), 1, "{waiting:?}");
    assert_eq!(waiting.changes[0].to.as_deref(), Some("1.1"));
    assert_ne!(
        waiting.mark,
        Some(told),
        "it names the state it goes on from"
    );
    live.asked(Ask::Apply(waiting.mark.unwrap()));
    settle(&mut live, &mut desk);
    let board = live.board(&mut desk);
    let versions: Vec<_> = board
        .packages
        .iter()
        .map(|p| (&*p.name, &*p.version))
        .collect();
    assert_eq!(
        versions[..3],
        [("clock", "1.1"), ("Memo", "1.1"), ("Sums", "1.0")]
    );
    assert!(board.waiting.is_none());
    desk.said();

    // Out again, and back with the moment before.
    let Stand::InUse(mark) = board.shelf[1].stands else {
        panic!("{board:?}")
    };
    live.asked(Ask::Take(mark));
    settle(&mut live, &mut desk);
    assert_eq!(desk.said(), "Sums 1.0 を外しました");
    assert_eq!(stands(&mut live, &mut desk)[1].2, Stand::Offered);
    live.asked(Ask::Take(mark));
    settle(&mut live, &mut desk);
    assert!(
        desk.said()
            .starts_with("外せませんでした: 押す間に中身が変わりました。もう一度選んでください")
    );
    live.asked(Ask::Undo);
    settle(&mut live, &mut desk);
    assert_eq!(stands(&mut live, &mut desk)[1].2, Stand::InUse(mark));
    let (result, out) = disk_run(&mut desk.disk, "pkg verify");
    assert_eq!(result, Ok(()), "{out}");
}

#[test]
fn a_program_that_fell_opens_again_in_the_version_before_when_only_it_changed() {
    let (mut desk, mut image, system, first) = live_store();
    let mut live = Live::new();
    live.step(0, &mut desk);
    let clock = first.packages[0].clone();
    // Its first version came alone, but there is no version before it.
    let one = stage(&mut desk, &mut image, &first, &system, |image| {
        vec![clock.clone(), app(image, "memo", "1.0", "メモ")]
    });
    live.step(LOOK_MS, &mut desk);
    update(&mut live, &mut desk, &["apply"]).0.unwrap();
    live.step(2 * LOOK_MS, &mut desk);
    desk.said();
    live.ended("memo", 7, Some("エラー 1".into()), 2 * LOOK_MS);
    live.step(2 * LOOK_MS + 1, &mut desk);
    assert_eq!(desk.said(), "メモ 1.0 が止まりました（エラー 1）");
    let again = |launch, back| Leads::Again { launch, back };
    assert_eq!(desk.leads, again(7, None));
    let state = |live: &mut Live, desk: &mut FakeDesk| {
        let board = live.board(desk);
        let memo = board.packages.iter().find(|p| p.name == "メモ").unwrap();
        (memo.version.clone(), memo.state.clone())
    };
    let fell = |why: &str| State::Fell(why.into());
    assert_eq!(
        state(&mut live, &mut desk),
        ("1.0".into(), fell("エラー 1"))
    );
    // It was opened again and closed by the person.
    live.ended("memo", 8, None, 2 * LOOK_MS + 2);
    assert_eq!(state(&mut live, &mut desk).1, State::Rests);

    // A newer version of it alone: now there is one to go back to. While
    // another request has the disk, the person is told a little later.
    let two = stage(&mut desk, &mut image, &one, &system, |image| {
        vec![clock.clone(), app(image, "memo", "2.0", "メモ")]
    });
    live.step(3 * LOOK_MS, &mut desk);
    update(&mut live, &mut desk, &["apply"]).0.unwrap();
    live.step(4 * LOOK_MS, &mut desk);
    desk.said();
    desk.busy = true;
    live.ended("memo", 9, Some("自分で中止".into()), 4 * LOOK_MS);
    live.step(4 * LOOK_MS + 1, &mut desk);
    assert_eq!(desk.said(), "");
    assert_eq!(live.next_look(4 * LOOK_MS + 1), Some(4 * LOOK_MS + 11));
    desk.busy = false;
    live.step(4 * LOOK_MS + 2, &mut desk);
    assert_eq!(desk.said(), "メモ 2.0 が止まりました（自分で中止）");
    assert_eq!(desk.leads, again(9, Some((true, one.number))));
    assert_eq!(state(&mut live, &mut desk).1, fell("自分で中止"));
    live.asked(Ask::Back(Profile::User, one.number, 9));
    live.step(4 * LOOK_MS + 3, &mut desk);
    assert_eq!(desk.opened, [9]);
    assert!(desk.said().contains("メモ 2.0 → 1.0"));
    live.step(5 * LOOK_MS, &mut desk);
    // What fell was the other version.
    assert_eq!(state(&mut live, &mut desk), ("1.0".into(), State::Rests));

    // An update that changed more than the program that fell: going back
    // would take the rest back too, so it is not offered.
    stage(&mut desk, &mut image, &two, &system, |image| {
        vec![
            image.server("clock", "1.1"),
            app(image, "memo", "3.0", "メモ"),
        ]
    });
    live.step(6 * LOOK_MS, &mut desk);
    update(&mut live, &mut desk, &["apply"]).0.unwrap();
    live.step(7 * LOOK_MS, &mut desk);
    live.ended("memo", 10, Some("エラー 1".into()), 7 * LOOK_MS);
    live.step(7 * LOOK_MS + 1, &mut desk);
    assert_eq!(desk.leads, again(10, None));

    // A store that does not answer does not keep the news back for long.
    desk.busy = true;
    desk.said();
    live.ended("memo", 11, Some("エラー 1".into()), 8 * LOOK_MS);
    live.step(8 * LOOK_MS + 1, &mut desk);
    assert_eq!(desk.said(), "");
    live.step(9 * LOOK_MS, &mut desk);
    assert_eq!(desk.said(), "memo が止まりました（エラー 1）");
    assert_eq!(desk.leads, again(11, None));
}

#[test]
fn the_shelf_on_the_command_line_asks_first_and_keeps_the_system_whole() {
    let mut image = Image::new();
    let supervisor = image.server("kagiroi-live-swap", "0.1.0");
    let desktop = image.core(Part::Desktop, "2.0", b"code");
    let memo = app(&mut image, "memo", "1.1", "Memo");
    // Signed with a key nobody here trusts.
    let forged = app(&mut image, "forged", "1.0", "Forged");
    let signature = Signature::sign(SignedKind::Package, forged.id, &[7; 32]);
    let signature = image.put(signature.to_canonical().as_bytes());
    image.packages.last_mut().unwrap().signature = Some(signature);
    let system = image.generation(Profile::System, 1, None, vec![supervisor, desktop]);
    let user = image.generation(Profile::User, 1, None, Vec::new());
    let _ = image.generation(Profile::Shelf, 1, None, vec![forged, memo]);
    let superblock = image.seal(1, &system, &user);
    image.bytes[..BLOCK].copy_from_slice(&superblock.encode().unwrap());
    let mut disk = disk_with(&image.bytes);

    let (_, out) = disk_run(&mut disk, "pkg shelf");
    assert!(
        out.contains("memo") && out.contains("入れられる") && out.contains("使う物: 画面"),
        "{out}"
    );
    let before = disk.bytes.clone();
    let (result, out) = disk_run(&mut disk, "pkg install memo --json");
    assert_eq!(
        (result, field(&out, "state")),
        (Ok(()), "needs_confirmation")
    );
    assert!(disk.bytes == before, "asking writes nothing");
    let line = format!(
        "pkg install memo --confirm {} --json",
        field(&out, "confirm")
    );
    let (result, out) = disk_run(&mut disk, &line);
    assert_eq!((result, field(&out, "state")), (Ok(()), "done"));
    // The word was for that very change.
    let code = |result: Result<(), Refusal>| match result {
        Err(Refusal::Coded { code, .. }) => code,
        other => panic!("{other:?}"),
    };
    assert_eq!(code(disk_run(&mut disk, &line).0), "PKG_GUEST_NO_CHANGE");
    let stale = line.replace("install", "remove");
    assert_eq!(
        code(disk_run(&mut disk, &stale).0),
        "PKG_GUEST_STALE_CONFIRMATION"
    );
    let (_, out) = disk_run(&mut disk, "pkg shelf --json");
    assert!(out.contains("\"name\":\"memo\",\"version\":\"1.1\",\"about\":\"Memo\",\"uses\":[\"画面\"],\"in_use\":\"1.1\""), "{out}");

    let before = disk.bytes.clone();
    for (line, why) in [
        ("pkg install forged", "PKG_GUEST_ADD_REFUSED"),
        ("pkg install nothing", "PKG_GUEST_NOT_ON_SHELF"),
        ("pkg remove nothing", "PKG_GUEST_NOT_IN_USE"),
        ("pkg remove kagiroi-live-swap", "PKG_GUEST_PART_OF_SYSTEM"),
        ("pkg remove kagiroi-desktop", "PKG_GUEST_PART_OF_SYSTEM"),
    ] {
        assert_eq!(code(disk_run(&mut disk, line).0), why, "{line}");
    }
    assert!(disk.bytes == before);
}

#[test]
fn a_long_request_is_handed_over_as_the_supervisor_takes_it() {
    let (mut desk, _, _, _) = live_store();
    let mut live = Live::new();
    desk.room = 0;
    live.step(0, &mut desk);
    live.step(1, &mut desk);
    assert_eq!(desk.fed, "");
    desk.room = usize::MAX;
    live.step(2, &mut desk);
    assert_eq!(desk.requests().len(), 3);
    assert_eq!(live.next_look(3), Some(LOOK_MS));
}

#[test]
fn every_form_the_usage_names_is_taken_and_nothing_else() {
    let (mut desk, _, _, _) = live_store();
    let mut live = Live::new();
    let forms = pkg::live::FORMS.trim_matches(['[', ']']);
    for form in forms.split(" | ") {
        let (verb, options) = form.split_once(' ').unwrap_or((form, ""));
        let options = options
            .strip_prefix('<')
            .and_then(|s| s.strip_suffix('>'))
            .unwrap_or(options);
        for option in options.split('|') {
            let words: Vec<&str> = core::iter::once(verb)
                .chain(option.split_ascii_whitespace())
                .map(|w| if w == "<名前>" { "clock" } else { w })
                .collect();
            assert_ne!(
                update(&mut live, &mut desk, &words).0,
                Err(Refusal::Misused),
                "{words:?}"
            );
        }
    }
    assert_eq!(
        update(&mut live, &mut desk, &["auto", "maybe"]).0,
        Err(Refusal::Misused)
    );
}

#[test]
fn the_background_supervisors_lines_are_told_apart_however_they_arrive() {
    let written = format!(
        "swapd: ready\n{LIVE_EVENT}started clock - 1.0 - deployed\n{}rollback clock\nlast",
        pkg::rollback::STORE_REQUEST
    );
    for size in [1, 7, written.len()] {
        let mut lines = Lines::default();
        let mut seen = Vec::new();
        for part in written.as_bytes().chunks(size) {
            lines.feed(part, &mut |said| {
                seen.push(match said {
                    Said::Store(words) => format!("store:{words}"),
                    Said::Event(line) => format!("event:{}", &line[LIVE_EVENT.len()..]),
                    Said::Text(text) => format!("text:{text}"),
                });
            });
        }
        assert_eq!(
            seen,
            [
                "text:swapd: ready",
                "event:started clock - 1.0 - deployed",
                "store:rollback clock"
            ]
        );
    }
}
