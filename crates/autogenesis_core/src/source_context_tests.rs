use super::launch::{self, Sealed, Slot};
use super::*;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt};
use std::sync::atomic::{AtomicU64, Ordering};

/// A directory under the system temporary directory, removed on drop, with a
/// private subdirectory (`0700`) to seal descriptors in.
struct Scratch(PathBuf);

impl Scratch {
    fn new() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let name = format!(
            "kagiroi-source-context-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        );
        let path = std::env::temp_dir().join(name);
        fs::create_dir_all(path.join("private")).unwrap();
        let path = fs::canonicalize(path).unwrap();
        fs::set_permissions(path.join("private"), fs::Permissions::from_mode(0o700)).unwrap();
        Self(path)
    }
    fn path(&self) -> &Path {
        &self.0
    }
    fn private(&self) -> PathBuf {
        self.0.join("private")
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// A source tree with `fixture` as its probe content, with or without `.git`.
fn tree(root: &Path, fixture: &str, git: bool) -> PathBuf {
    fs::create_dir_all(root.join("xtask/fixtures")).unwrap();
    fs::write(
        root.join("Cargo.toml"),
        "[workspace]\nmembers = [\"xtask\"]\n",
    )
    .unwrap();
    fs::write(
        root.join("xtask/Cargo.toml"),
        "[package]\nname = \"xtask\"\nversion = \"0.1.0\"\n",
    )
    .unwrap();
    fs::write(root.join("xtask/fixtures/probe.txt"), fixture).unwrap();
    if git {
        fs::create_dir_all(root.join(".git")).unwrap();
    }
    fs::canonicalize(root).unwrap()
}

fn executable(dir: &Path, bytes: &[u8]) -> (PathBuf, String) {
    let path = dir.join(format!("exe-{}", bytes.len()));
    fs::write(&path, bytes).unwrap();
    let digest = executable_digest(&path).unwrap();
    (path, digest)
}

const GENERATION: &str = "sha256:6767676767676767676767676767676767676767676767676767676767676767";
/// The request of `role`: a controller checkout bound by an attested source
/// generation, a candidate or test view walked.
fn request(role: SourceRole, root: &Path) -> ContextRequest<'_> {
    ContextRequest {
        role,
        root,
        view: match role {
            SourceRole::ControllerCheckout => ViewRequest::Attested {
                kind: ViewKind::GitGeneration,
                digest: GENERATION,
            },
            _ => ViewRequest::Walk,
        },
        attempt_id: "attempt-1",
        attempt_nonce: "nonce:0001",
        read: &["."],
        write: &["out"],
        write_external: &[],
    }
}

fn seal_value(scratch: &Scratch, value: &Value) -> Sealed {
    launch::seal(value, &scratch.private()).unwrap()
}

fn sealed(scratch: &Scratch, role: SourceRole, root: &Path, digest: &str) -> Sealed {
    seal_value(scratch, &descriptor(&request(role, root), digest).unwrap())
}

/// Arbitrary bytes behind a descriptor with no name left (no shape check:
/// for descriptors `seal` would not produce).
fn raw_sealed(scratch: &Scratch, bytes: &[u8]) -> (fs::File, String) {
    let file = launch::write_and_unlink(&scratch.private(), bytes, Slot::Descriptor).unwrap();
    (file, format!("sha256:{}", hex(&Sha256::digest(bytes))))
}

fn resolve<R: Role>(sealed: &Sealed, exe: &Path) -> Result<SourceContext<R>, SourceContextError> {
    SourceContext::<R>::from_descriptor_file(sealed.file(), sealed.sha256(), exe)
}

#[test]
#[cfg(any(target_os = "macos", target_os = "ios"))]
fn a_recursive_xtask_gets_original_bytes_in_a_new_read_only_inode() {
    let scratch = Scratch::new();
    let root = tree(&scratch.path().join("checkout"), "one", true);
    let (exe, digest) = executable(scratch.path(), b"verified-xtask");
    let value = descriptor(&request(SourceRole::ControllerCheckout, &root), &digest).unwrap();
    let original_bytes = serde_json::to_vec_pretty(&value).unwrap();
    let (fd, original_sha) = raw_sealed(&scratch, &original_bytes);
    let context =
        SourceContext::<ControllerCheckout>::from_descriptor_file(&fd, &original_sha, &exe)
            .unwrap();
    let issued = context
        .seal_same_executable(&exe, &scratch.private())
        .unwrap();
    assert_eq!(issued.sha256(), original_sha);
    assert_ne!(
        fd.metadata().unwrap().ino(),
        issued.file().metadata().unwrap().ino()
    );
    let child = resolve::<ControllerCheckout>(&issued, &exe).unwrap();
    assert_eq!(child.summary(), context.summary());
    fs::write(&exe, b"another tool").unwrap();
    assert_eq!(
        code(context.seal_same_executable(&exe, &scratch.private())),
        ErrorCode::CompileInputMismatch
    );
}

/// The refusal code; a panic points at the caller (the case that was
/// accepted).
#[track_caller]
fn code<T>(result: Result<T, SourceContextError>) -> ErrorCode {
    match result {
        Ok(_) => panic!("expected a refusal"),
        Err(error) => error.code(),
    }
}

/// A gitless candidate inside another repository resolves to itself, as the
/// view a test reads; the same descriptor is refused for another role, and a
/// gitless tree is never a controller checkout.
#[test]
fn a_gitless_candidate_in_a_parent_repository_is_its_own_view() {
    let scratch = Scratch::new();
    let parent = tree(&scratch.path().join("parent"), "parent", true);
    let candidate = tree(&parent.join("out/candidates/c1"), "candidate", false);
    let (exe, digest) = executable(scratch.path(), b"exe");
    let sealed_view = sealed(&scratch, SourceRole::TestSourceView, &candidate, &digest);
    let view: SourceContext<TestSourceView> = resolve(&sealed_view, &exe).unwrap();
    assert_eq!(view.root(), candidate);
    assert_eq!(view.role(), SourceRole::TestSourceView);
    assert_eq!(
        fs::read_to_string(view.check_read("xtask/fixtures/probe.txt").unwrap()).unwrap(),
        "candidate"
    );
    assert!(matches!(view.view(), ViewBinding::Observed { .. }));
    assert_eq!(view.attempt().unwrap().nonce, "nonce:0001");
    let summary = view.summary();
    assert_eq!(summary["acceptance_eligible"], false);
    assert_eq!(summary["descriptor"]["sha256"], sealed_view.sha256());
    assert_eq!(summary["descriptor"]["fd"], DESCRIPTOR_FD);

    assert_eq!(
        code(resolve::<ControllerCheckout>(&sealed_view, &exe)),
        ErrorCode::WrongRole
    );
    let controller = sealed(
        &scratch,
        SourceRole::ControllerCheckout,
        &candidate,
        &digest,
    );
    assert_eq!(
        code(resolve::<ControllerCheckout>(&controller, &exe)),
        ErrorCode::NotASourceTree
    );
    // The legacy route does not climb from the candidate into the parent.
    assert_eq!(
        code(resolve_legacy_start_directory(&candidate)),
        ErrorCode::LegacyStartDirectoryNotCheckout
    );
}

#[test]
fn a_changed_view_a_replaced_root_and_another_executable_are_refused() {
    let scratch = Scratch::new();
    let root = tree(&scratch.path().join("b"), "b", false);
    let (exe, digest) = executable(scratch.path(), b"exe");
    let sealed = sealed(&scratch, SourceRole::TestSourceView, &root, &digest);
    resolve::<TestSourceView>(&sealed, &exe).unwrap();

    // Outputs and metadata outside the view do not change it.
    fs::create_dir_all(root.join("out/bin")).unwrap();
    fs::write(root.join("out/bin/placed"), b"binary").unwrap();
    fs::create_dir_all(root.join(".git")).unwrap();
    resolve::<TestSourceView>(&sealed, &exe).unwrap();

    fs::write(root.join("xtask/fixtures/probe.txt"), "edited").unwrap();
    assert_eq!(
        code(resolve::<TestSourceView>(&sealed, &exe)),
        ErrorCode::ViewDigestMismatch
    );
    fs::write(root.join("xtask/fixtures/probe.txt"), "b").unwrap();

    let (other, _) = executable(scratch.path(), b"other executable");
    assert_eq!(
        code(resolve::<TestSourceView>(&sealed, &other)),
        ErrorCode::CompileInputMismatch
    );

    // The same path, the same content, another directory.
    fs::rename(&root, scratch.path().join("b-old")).unwrap();
    tree(&root, "b", false);
    assert_eq!(
        code(resolve::<TestSourceView>(&sealed, &exe)),
        ErrorCode::RootReplaced
    );
    fs::remove_dir_all(&root).unwrap();
    assert_eq!(
        code(resolve::<TestSourceView>(&sealed, &exe)),
        ErrorCode::RootUnavailable
    );
}

#[test]
fn malformed_descriptors_are_refused() {
    let scratch = Scratch::new();
    let root = tree(&scratch.path().join("b"), "b", false);
    let checkout = tree(&scratch.path().join("c"), "c", true);
    let (exe, digest) = executable(scratch.path(), b"exe");
    let good = descriptor(&request(SourceRole::TestSourceView, &root), &digest).unwrap();
    let resolve_raw = |value: &Value| {
        let (file, sha) = raw_sealed(&scratch, &serde_json::to_vec(value).unwrap());
        SourceContext::<TestSourceView>::from_descriptor_file(&file, &sha, &exe)
    };
    let with = |pointer: &str, replacement: Value| {
        let mut value = good.clone();
        *value.pointer_mut(pointer).unwrap() = replacement;
        value
    };
    let mut unknown = good.clone();
    unknown["fallback_root"] = json!("/");
    assert_eq!(code(resolve_raw(&unknown)), ErrorCode::DescriptorInvalid);
    for (pointer, replacement) in [
        ("/schema", json!("v0")),
        ("/schema", json!(GRANT_SCHEMA)),
        ("/role", json!("tool")),
        ("/view/digest", json!("sha256:00")),
        ("/view/kind", json!("kagiroi.source_view.unknown.v1")),
        // A source generation binds a controller checkout, not a test view.
        ("/view/kind", json!(ViewKind::GitGeneration.as_str())),
        // A Git tree id is an object id, not a sha256 label.
        ("/view/kind", json!(ViewKind::GitTree.as_str())),
        ("/compile_inputs/executable_sha256", json!("sha256:zz")),
        ("/attempt/nonce", json!("a b")),
        ("/access/write", json!(["."])),
        ("/access/read", json!(["../x"])),
        ("/access/read", json!([])),
        ("/access/write_external", json!([root.join("out")])),
    ] {
        assert_eq!(
            code(resolve_raw(&with(pointer, replacement.clone()))),
            ErrorCode::DescriptorInvalid,
            "{pointer} = {replacement}"
        );
    }
    assert_eq!(
        code(resolve_raw(&with("/root", json!("relative")))),
        ErrorCode::RootNotCanonical
    );
    let link = scratch.path().join("link");
    std::os::unix::fs::symlink(&root, &link).unwrap();
    assert_eq!(
        code(resolve_raw(&with("/root", json!(link)))),
        ErrorCode::RootNotCanonical
    );
    // A walked view does not bind a controller checkout.
    let mut walked_checkout =
        descriptor(&request(SourceRole::TestSourceView, &checkout), &digest).unwrap();
    walked_checkout["role"] = json!(SourceRole::ControllerCheckout.as_str());
    let (file, sha) = raw_sealed(&scratch, &serde_json::to_vec(&walked_checkout).unwrap());
    assert_eq!(
        code(SourceContext::<ControllerCheckout>::from_descriptor_file(
            &file, &sha, &exe
        )),
        ErrorCode::DescriptorInvalid
    );
    // The issuer refuses the same combinations before sealing anything.
    let mut walked = request(SourceRole::ControllerCheckout, &checkout);
    walked.view = ViewRequest::Walk;
    assert_eq!(
        code(descriptor(&walked, &digest)),
        ErrorCode::DescriptorInvalid
    );
    let mut attested_walk = request(SourceRole::TestSourceView, &root);
    attested_walk.view = ViewRequest::Attested {
        kind: ViewKind::Tree,
        digest: GENERATION,
    };
    assert_eq!(
        code(descriptor(&attested_walk, &digest)),
        ErrorCode::DescriptorInvalid
    );
    resolve_raw(&good).unwrap();
}

#[test]
fn reads_and_writes_stay_in_the_declared_scope() {
    let scratch = Scratch::new();
    let root = tree(&scratch.path().join("b"), "b", false);
    let external = scratch.path().join("scratch");
    let (exe, digest) = executable(scratch.path(), b"exe");
    let mut req = request(SourceRole::TestSourceView, &root);
    let externals = [external.as_path()];
    req.read = &["xtask"];
    req.write_external = &externals;
    let sealed = seal_value(&scratch, &descriptor(&req, &digest).unwrap());
    let context = resolve::<TestSourceView>(&sealed, &exe).unwrap();
    assert_eq!(
        context.check_read("xtask/Cargo.toml").unwrap(),
        root.join("xtask/Cargo.toml")
    );
    assert_eq!(
        context.check_read(root.join("xtask/a")).unwrap(),
        root.join("xtask/a")
    );
    for denied in ["Cargo.toml", "xtask/../Cargo.toml", "/etc/passwd"] {
        assert_eq!(
            code(context.check_read(denied)),
            ErrorCode::AccessDenied,
            "{denied}"
        );
    }
    assert_eq!(context.check_write("out/x").unwrap(), root.join("out/x"));
    assert_eq!(
        context.check_write(external.join("y")).unwrap(),
        external.join("y")
    );
    assert_eq!(
        code(context.check_write("xtask/src")),
        ErrorCode::AccessDenied
    );
    assert_eq!(
        code(context.check_write(scratch.path().join("elsewhere"))),
        ErrorCode::AccessDenied
    );
}

#[test]
fn the_legacy_route_takes_only_the_exact_start_directory() {
    let scratch = Scratch::new();
    let b = tree(&scratch.path().join("b"), "b", true);
    let c = tree(&scratch.path().join("c"), "c", true);
    let context = resolve_legacy_start_directory(&b).unwrap();
    assert_eq!(context.root(), b);
    assert!(context.legacy_adapter());
    assert_eq!(context.view(), &ViewBinding::Unbound);
    assert_eq!(context.summary()["acceptance_eligible"], false);
    assert_eq!(context.summary()["view"]["verification"], "unbound");
    assert_eq!(
        code(resolve_legacy_start_directory(&b.join("xtask"))),
        ErrorCode::LegacyStartDirectoryNotCheckout
    );
    assert_eq!(
        code(resolve_legacy_start_directory(Path::new("relative"))),
        ErrorCode::LegacyStartDirectoryNotCheckout
    );
    // The same checkout through a symlink is refused, not resolved.
    let link = scratch.path().join("link-to-b");
    std::os::unix::fs::symlink(&b, &link).unwrap();
    assert_eq!(
        code(resolve_legacy_start_directory(&link)),
        ErrorCode::RootNotCanonical
    );
    fs::create_dir_all(b.join("out/broker")).unwrap();
    fs::write(b.join(ENTRY_LOCK), json!({"checkout_root": c}).to_string()).unwrap();
    assert_eq!(
        code(resolve_legacy_start_directory(&b)),
        ErrorCode::EntryLockNamesAnotherCheckout
    );
    fs::write(b.join(ENTRY_LOCK), "not json").unwrap();
    assert_eq!(
        code(resolve_legacy_start_directory(&b)),
        ErrorCode::EntryLockUnreadable
    );
    fs::write(b.join(ENTRY_LOCK), json!({"checkout_root": b}).to_string()).unwrap();
    resolve_legacy_start_directory(&b).unwrap();
}

#[test]
fn the_cargo_test_declaration_is_the_run_time_package_directory() {
    let scratch = Scratch::new();
    let b = tree(&scratch.path().join("b"), "b", false);
    let manifest = b.join("xtask");
    let manifest_str = manifest.to_str().unwrap();
    let context =
        resolve_cargo_test_declaration(manifest.as_os_str(), manifest_str, "xtask").unwrap();
    assert_eq!(context.root(), b);
    assert_eq!(context.origin(), &Origin::CargoTestDeclaration);
    assert_eq!(context.view(), &ViewBinding::Unbound);
    // Built elsewhere: the declaration does not stand in for a descriptor.
    assert_eq!(
        code(resolve_cargo_test_declaration(
            manifest.as_os_str(),
            "/elsewhere/xtask",
            "xtask"
        )),
        ErrorCode::CargoDeclarationRelocated
    );
    assert_eq!(
        code(resolve_cargo_test_declaration(
            manifest.as_os_str(),
            manifest_str,
            "tools/x"
        )),
        ErrorCode::NotASourceTree
    );
    let nested = b.join("tools/x");
    fs::create_dir_all(&nested).unwrap();
    let nested_str = nested.to_str().unwrap();
    assert_eq!(
        resolve_cargo_test_declaration(nested.as_os_str(), nested_str, "tools/x")
            .unwrap()
            .root(),
        b
    );

    let (exe, digest) = executable(scratch.path(), b"exe");
    let sealed = sealed(&scratch, SourceRole::TestSourceView, &b, &digest);
    let described = resolve::<TestSourceView>(&sealed, &exe).unwrap();
    check_cargo_declaration_agrees(&described, manifest.as_os_str(), "xtask").unwrap();
    let other = tree(&scratch.path().join("other"), "o", false);
    assert_eq!(
        code(check_cargo_declaration_agrees(
            &described,
            other.join("xtask").as_os_str(),
            "xtask"
        )),
        ErrorCode::DeclarationsConflict
    );
}

/// The walk covers names, content and modes, and refuses what it cannot
/// bind: a symlink (top level or nested) and a special file.
#[test]
fn the_view_digest_covers_names_content_modes_and_refuses_links() {
    let scratch = Scratch::new();
    let root = tree(&scratch.path().join("b"), "b", false);
    let base = view_digest(&root).unwrap();
    for excluded in VIEW_EXCLUDED_TOP_LEVEL {
        fs::create_dir_all(root.join(excluded)).unwrap();
        fs::write(root.join(excluded).join("x"), "x").unwrap();
    }
    assert_eq!(view_digest(&root).unwrap(), base);
    // Only top-level entries are excluded.
    fs::create_dir_all(root.join("xtask/out")).unwrap();
    let nested = view_digest(&root).unwrap();
    assert_ne!(nested, base);
    let file = root.join("xtask/fixtures/probe.txt");
    let original = fs::metadata(&file).unwrap().permissions();
    fs::set_permissions(&file, fs::Permissions::from_mode(0o755)).unwrap();
    assert_ne!(view_digest(&root).unwrap(), nested);
    fs::set_permissions(&file, original).unwrap();
    assert_eq!(view_digest(&root).unwrap(), nested);
    for link in [root.join("link"), root.join("xtask/fixtures/link")] {
        std::os::unix::fs::symlink("probe.txt", &link).unwrap();
        assert_eq!(code(view_digest(&root)), ErrorCode::ViewUnreadable);
        let (_, digest) = executable(scratch.path(), b"exe");
        assert_eq!(
            code(descriptor(
                &request(SourceRole::TestSourceView, &root),
                &digest
            )),
            ErrorCode::ViewUnreadable
        );
        fs::remove_file(&link).unwrap();
    }
    assert_eq!(view_digest(&root).unwrap(), nested);
    let made = std::process::Command::new("/usr/bin/mkfifo")
        .arg(root.join("xtask/fifo"))
        .status()
        .unwrap();
    assert!(made.success());
    assert_eq!(code(view_digest(&root)), ErrorCode::ViewUnreadable);
}

/// Removes the thread's read hook when the test ends.
struct Hook;

impl Hook {
    fn set(hook: impl FnMut(ReadPhase, &Path) + 'static) -> Self {
        READ_HOOK.with(|slot| *slot.borrow_mut() = Some(Box::new(hook)));
        Self
    }
}

impl Drop for Hook {
    fn drop(&mut self) {
        READ_HOOK.with(|slot| *slot.borrow_mut() = None);
    }
}

const BOUND: usize = MAX_DESCRIPTOR_BYTES as usize;

/// A valid descriptor for `root` padded with trailing whitespace (still
/// valid JSON) to exactly `total` bytes.
fn padded(root: &Path, digest: &str, total: usize) -> Vec<u8> {
    let value = descriptor(&request(SourceRole::TestSourceView, root), digest).unwrap();
    let mut bytes = serde_json::to_vec(&value).unwrap();
    assert!(bytes.len() <= total);
    bytes.resize(total, b' ');
    bytes
}

/// `bytes` behind a read-only descriptor with no name left whose creating
/// writer is kept (as an issuer that did not close it would).
fn sealed_keeping_writer(dir: &Path, bytes: &[u8]) -> (fs::File, fs::File, String) {
    use std::io::Write;
    let path = dir.join("kept-writer");
    let mut writer = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o400)
        .open(&path)
        .unwrap();
    writer.write_all(bytes).unwrap();
    let reader = fs::File::open(&path).unwrap();
    fs::remove_file(&path).unwrap();
    (
        reader,
        writer,
        format!("sha256:{}", hex(&Sha256::digest(bytes))),
    )
}

/// A descriptor that grows while it is read (through a writer kept open) is
/// cut at the bound and refused before it is parsed.
#[test]
fn a_descriptor_growing_while_read_is_cut_at_the_bound() {
    use std::io::Write;
    let scratch = Scratch::new();
    let root = tree(&scratch.path().join("b"), "b", false);
    let (exe, digest) = executable(scratch.path(), b"exe");
    let (reader, writer, sha) =
        sealed_keeping_writer(&scratch.private(), &padded(&root, &digest, BOUND - 1));
    let mut writer = Some(writer);
    let _hook = Hook::set(move |phase, path| {
        if phase == ReadPhase::AfterChunk
            && path == Path::new(SEALED_READ)
            && let Some(mut writer) = writer.take()
        {
            writer.write_all(&vec![b' '; 4 * BOUND]).unwrap();
        }
    });
    assert_eq!(
        code(SourceContext::<TestSourceView>::from_descriptor_file(
            &reader, &sha, &exe
        )),
        ErrorCode::DescriptorTooLarge
    );
}

/// A writer that outlived the seal and writes to the same inode, before or
/// while the descriptor is read, changes the bytes; the digest from the
/// handoff refuses them.
#[test]
fn a_write_through_a_remaining_writer_is_refused_by_the_digest() {
    use std::io::{Seek, SeekFrom, Write};
    let scratch = Scratch::new();
    let root = tree(&scratch.path().join("b"), "b", false);
    let other = tree(&scratch.path().join("other"), "o", false);
    let (exe, digest) = executable(scratch.path(), b"exe");
    // Same length, another root: valid JSON either way.
    let original = serde_json::to_vec(
        &descriptor(&request(SourceRole::TestSourceView, &root), &digest).unwrap(),
    )
    .unwrap();
    let mut replacement = serde_json::to_vec(
        &descriptor(&request(SourceRole::TestSourceView, &other), &digest).unwrap(),
    )
    .unwrap();
    let length = original.len().max(replacement.len());
    let mut original = original;
    original.resize(length, b' ');
    replacement.resize(length, b' ');

    let (reader, mut writer, sha) = sealed_keeping_writer(&scratch.private(), &original);
    let context =
        SourceContext::<TestSourceView>::from_descriptor_file(&reader, &sha, &exe).unwrap();
    writer.seek(SeekFrom::Start(0)).unwrap();
    writer.write_all(&replacement).unwrap();
    // After the check: the context made from the bytes read stays what it
    // was (nothing reads the descriptor again)...
    assert_eq!(context.root(), root);
    assert_eq!(context.summary()["descriptor"]["sha256"], sha.as_str());
    // ...and a new read of the changed bytes is refused.
    assert_eq!(
        code(SourceContext::<TestSourceView>::from_descriptor_file(
            &reader, &sha, &exe
        )),
        ErrorCode::DescriptorDigestMismatch
    );

    // While read: a byte past the first chunk changes after that chunk.
    let long = padded(&root, &digest, 3 * READ_CHUNK);
    let (reader, writer, sha) = sealed_keeping_writer(&scratch.private(), &long);
    let mut writer = Some(writer);
    let _hook = Hook::set(move |phase, path| {
        if phase == ReadPhase::AfterChunk
            && path == Path::new(SEALED_READ)
            && let Some(mut writer) = writer.take()
        {
            writer
                .seek(SeekFrom::Start((2 * READ_CHUNK) as u64))
                .unwrap();
            writer.write_all(b"\t").unwrap();
        }
    });
    assert_eq!(
        code(SourceContext::<TestSourceView>::from_descriptor_file(
            &reader, &sha, &exe
        )),
        ErrorCode::DescriptorDigestMismatch
    );
}

/// What is not a sealed descriptor is refused through the descriptor itself,
/// without waiting: a file that still has a name, a descriptor open for
/// writing, a file with write permission bits, a pipe and a directory.
#[test]
fn descriptors_that_are_not_sealed_are_refused() {
    use std::io::Write;
    let scratch = Scratch::new();
    let root = tree(&scratch.path().join("b"), "b", false);
    let (exe, digest) = executable(scratch.path(), b"exe");
    let bytes = padded(&root, &digest, 1024);
    let sha = format!("sha256:{}", hex(&Sha256::digest(&bytes)));
    let check = |file: &fs::File, sha: &str| {
        SourceContext::<TestSourceView>::from_descriptor_file(file, sha, &exe)
    };

    // A name is left.
    let named = scratch.private().join("named");
    fs::write(&named, &bytes).unwrap();
    fs::set_permissions(&named, fs::Permissions::from_mode(0o400)).unwrap();
    let file = fs::File::open(&named).unwrap();
    assert_eq!(file.metadata().unwrap().nlink(), 1);
    assert_eq!(code(check(&file, &sha)), ErrorCode::DescriptorNotSealed);

    // Open for writing (and reading), no name left, read-only mode.
    let path = scratch.private().join("read-write");
    let mut read_write = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create_new(true)
        .mode(0o400)
        .open(&path)
        .unwrap();
    read_write.write_all(&bytes).unwrap();
    fs::remove_file(&path).unwrap();
    assert_eq!(
        code(check(&read_write, &sha)),
        ErrorCode::DescriptorNotSealed
    );

    // Read-only descriptor, no name left, but the mode allows writing.
    let path = scratch.private().join("writable-mode");
    fs::write(&path, &bytes).unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
    let file = fs::File::open(&path).unwrap();
    fs::remove_file(&path).unwrap();
    assert_eq!(code(check(&file, &sha)), ErrorCode::DescriptorNotSealed);

    // A pipe with its writer still open: refused at once, not waited on.
    let (reader, writer) = std::io::pipe().unwrap();
    let pipe = fs::File::from(std::os::fd::OwnedFd::from(reader));
    let (sender, receiver) = std::sync::mpsc::channel();
    let exe_for_thread = exe.clone();
    let sha_for_thread = sha.clone();
    std::thread::spawn(move || {
        let result = SourceContext::<TestSourceView>::from_descriptor_file(
            &pipe,
            &sha_for_thread,
            &exe_for_thread,
        );
        let _ = sender.send(result.map(|_| ()).map_err(|error| error.code()));
    });
    match receiver.recv_timeout(std::time::Duration::from_secs(10)) {
        Ok(result) => assert_eq!(result, Err(ErrorCode::DescriptorNotSealed)),
        Err(_) => {
            drop(writer);
            panic!("reading a pipe as a descriptor waited for its writer");
        }
    }
    drop(writer);

    let directory = fs::File::open(scratch.private()).unwrap();
    assert_eq!(
        code(check(&directory, &sha)),
        ErrorCode::DescriptorNotSealed
    );
}

/// The same substitution inside a walked view, after the directory was
/// listed: refused, where following the link would hash identical bytes.
#[test]
fn a_symlinked_directory_substituted_during_the_walk_is_refused() {
    let scratch = Scratch::new();
    let root = tree(&scratch.path().join("b"), "b", false);
    let target = root.join("xtask/fixtures/probe.txt");
    let swap = root.join("xtask");
    let _hook = Hook::set(move |phase, path| {
        if phase == ReadPhase::BeforeOpen && path == target {
            fs::rename(swap.join("fixtures"), swap.join("fixtures-real")).unwrap();
            std::os::unix::fs::symlink("fixtures-real", swap.join("fixtures")).unwrap();
        }
    });
    assert_eq!(code(view_digest(&root)), ErrorCode::ViewUnreadable);
}

#[test]
fn worker_reissue_preserves_the_original_attempt_view_and_access() {
    let scratch = Scratch::new();
    let root = tree(&scratch.path().join("controller"), "ctrl", true);
    let (exe, parent_digest) = executable(scratch.path(), b"controller");
    let worker_digest = format!("sha256:{}", "e".repeat(64));
    let mut req = request(SourceRole::ControllerCheckout, &root);
    req.read = &["xtask"];
    let parent = descriptor(&req, &parent_digest).unwrap();
    let sealed = seal_value(&scratch, &parent);
    let ctx = resolve::<ControllerCheckout>(&sealed, &exe).unwrap();
    let issue = |generation, action, nonce, digest| {
        ctx.worker_descriptor(&root, generation, action, nonce, digest)
    };
    let child = issue(
        GENERATION,
        req.attempt_id,
        req.attempt_nonce,
        &worker_digest,
    )
    .unwrap();
    let mut expected = parent;
    expected["compile_inputs"]["executable_sha256"] = json!(worker_digest);
    assert_eq!(child, expected);
    assert!(issue(GENERATION, "other", req.attempt_nonce, &worker_digest).is_err());
    assert!(issue(GENERATION, req.attempt_id, "other", &worker_digest).is_err());
    assert!(
        issue(
            &parent_digest,
            req.attempt_id,
            req.attempt_nonce,
            &worker_digest
        )
        .is_err()
    );
    assert!(issue(GENERATION, req.attempt_id, req.attempt_nonce, "broken").is_err());
}

#[test]
fn a_descriptor_at_the_size_bound_is_read_and_one_byte_over_is_refused() {
    let scratch = Scratch::new();
    let root = tree(&scratch.path().join("b"), "b", false);
    let (exe, digest) = executable(scratch.path(), b"exe");
    let (file, sha) = raw_sealed(&scratch, &padded(&root, &digest, BOUND));
    SourceContext::<TestSourceView>::from_descriptor_file(&file, &sha, &exe).unwrap();
    let (file, sha) = raw_sealed(&scratch, &padded(&root, &digest, BOUND + 1));
    assert_eq!(
        code(SourceContext::<TestSourceView>::from_descriptor_file(
            &file, &sha, &exe
        )),
        ErrorCode::DescriptorTooLarge
    );
    // The issuer does not seal one either.
    let mut value = descriptor(&request(SourceRole::TestSourceView, &root), &digest).unwrap();
    value["attempt"]["id"] = json!("x".repeat(BOUND));
    assert_eq!(
        code(launch::seal(&value, &scratch.private())),
        ErrorCode::DescriptorTooLarge
    );
}
