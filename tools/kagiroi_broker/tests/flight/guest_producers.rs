use super::*;
use kagiroi_broker::{native_guest::producers::Xtask, protected_assets::Reader};

fn roots(root: &Path) -> kagiroi_broker::scheduler::StateRoots {
    let loaded = kagiroi_broker::policy::load_from(root).unwrap();
    let git = kagiroi_broker::gitio::Git::new(&loaded.policy, Path::new("/usr/bin/git"));
    kagiroi_broker::scheduler::StateRoots::discover(&git, root, &Vec::new()).unwrap()
}
/// A completed owner that carries the bash custodian's `process-custody-v1`
/// directory is not a native origin: `Xtask::open` (through
/// `CompletedOwner::open`) refuses it, and the same owner without it is
/// accepted again. The bash custody is reconstructed by its exact layout on a
/// real native owner, so no bash broker runs.
#[test]
fn qemu_producer_does_not_adopt_an_owner_with_bash_custody_as_a_native_origin() {
    use std::os::unix::fs::DirBuilderExt;
    let f = prebuilt_checkout();
    let root = &f.root;
    let output = prebuilt_command(root, false).output().unwrap();
    assert!(output.status.success(), "{output:?}");
    let terminal_path = evidence(&output).last().unwrap().to_string();
    let terminal = json_at(root, &terminal_path);
    let source = terminal["source_generation"].as_str().unwrap();
    let roots = roots(root);
    let open = || {
        Xtask::open(
            root,
            &roots,
            source,
            kagiroi_broker::prebuilt::Profile::Debug,
            &mut Reader::default(),
            kagiroi_broker::hostproc::monotonic_ms() + 10000,
        )
    };
    assert!(open().is_ok(), "the native owner is a native origin");
    let owner = Path::new(&terminal_path).parent().unwrap();
    let custody = owner.join("process-custody-v1");
    fs::DirBuilder::new().mode(0o700).create(&custody).unwrap();
    let bytes = fs::read(&terminal_path).unwrap();
    assert!(open().is_err(), "an owner with bash custody was adopted");
    assert_eq!(fs::read(&terminal_path).unwrap(), bytes);
    assert!(custody.is_dir(), "the bash custody stays as it is");
    fs::remove_dir(&custody).unwrap();
    assert!(open().is_ok());
    assert!(!active(root).exists());
}
#[test]
fn qemu_producer_holds_the_original_native_prebuilt_and_rejects_later_stages_or_rebinding() {
    let f = prebuilt_checkout();
    let root = &f.root;
    let output = prebuilt_command(root, false).output().unwrap();
    assert!(output.status.success(), "{output:?}");
    let terminal_path = evidence(&output).last().unwrap().to_string();
    let terminal = json_at(root, &terminal_path);
    let source = terminal["source_generation"].as_str().unwrap();
    let roots = roots(root);
    let deadline = kagiroi_broker::hostproc::monotonic_ms() + 10000;
    let held = Xtask::open(
        root,
        &roots,
        source,
        kagiroi_broker::prebuilt::Profile::Debug,
        &mut Reader::default(),
        deadline,
    )
    .unwrap();
    assert_eq!(
        held.projection_fields()["xtask_path"],
        "out/cargo/debug/xtask"
    );
    held.check(deadline).unwrap();
    assert!(
        Xtask::open(
            root,
            &roots,
            &"f".repeat(64),
            kagiroi_broker::prebuilt::Profile::Debug,
            &mut Reader::default(),
            deadline
        )
        .is_err()
    );
    let owner = Path::new(&terminal_path).parent().unwrap();
    let original = fs::read(&terminal_path).unwrap();
    let stage = owner.join(".result.stage.json");
    fs::write(&stage, b"unknown frontier").unwrap();
    assert!(held.check(deadline).is_err());
    assert_eq!(fs::read(&stage).unwrap(), b"unknown frontier");
    assert_eq!(fs::read(&terminal_path).unwrap(), original);
    fs::remove_file(&stage).unwrap();
    held.check(deadline).unwrap();
    let binary = root.join("out/cargo/debug/xtask");
    let replacement = f.scratch.join("replacement");
    fs::copy(&binary, &replacement).unwrap();
    fs::rename(replacement, &binary).unwrap();
    assert!(held.check(deadline).is_err());
    assert!(!active(root).exists());
}
