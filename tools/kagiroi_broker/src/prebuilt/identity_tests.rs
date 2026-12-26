//! PrebuiltXtaskInputIdentityV1 over real Git checkouts in temporary
//! directories with hand-written Cargo dep-info. Not Cargo execution or
//! acceptance evidence.
use super::*;
use crate::policy::testing::checkout_policy;
use crate::prebuilt::tests::{Unit, write_units};
use std::os::unix::fs::PermissionsExt;

fn git() -> Git {
    Git::new(&checkout_policy().policy, Path::new("/usr/bin/git"))
}
fn run_git(root: &Path, args: &[&str]) {
    let output = git()
        .command(root)
        .args(args)
        .env("GIT_AUTHOR_NAME", "fixture")
        .env("GIT_AUTHOR_EMAIL", "fixture@example.invalid")
        .env("GIT_COMMITTER_NAME", "fixture")
        .env("GIT_COMMITTER_EMAIL", "fixture@example.invalid")
        .output()
        .unwrap();
    assert!(output.status.success(), "{args:?}: {output:?}");
}
fn write(root: &Path, path: &str, body: &str) {
    let path = root.join(path);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(&path, body).unwrap();
}
fn env(pairs: &[(&str, &str)]) -> Env {
    pairs
        .iter()
        .map(|(k, v)| (k.as_bytes().to_vec(), v.as_bytes().to_vec()))
        .collect()
}

/// A workspace with an `app` binary (the dep-info target), a `lib` path
/// dependency with a build script, and an unrelated `docs/` file.
struct Workspace {
    _temporary: tempfile::TempDir,
    root: PathBuf,
}
/// The fixture build's Cargo units: the bin unit (its dep-info records
/// `bin_env`), the `lib` unit it depends on, and the lib's build-script run
/// and compilation, which have no dep-info in `deps/`.
const BIN: u64 = 0xb1;
const LIB: u64 = 0xc1;
const RUN: u64 = 0xc2;
const BUILD: u64 = 0xc3;
fn write_build_units(root: &Path, bin_env: &str, lib_env: &str) {
    let binary = root.join("out/cargo/debug/xtask");
    let main = root.join("app/src/main.rs");
    let lib = root.join("lib/src/lib.rs");
    write_units(
        root,
        &[
            Unit {
                dir: "app-00000000000000b1",
                file: "bin-xtask",
                hash: BIN,
                deps: &[LIB],
                depinfo: Some(format!(
                    "{}: {}\n{bin_env}",
                    binary.display(),
                    main.display()
                )),
            },
            Unit {
                dir: "lib-00000000000000c1",
                file: "lib-lib",
                hash: LIB,
                deps: &[RUN],
                depinfo: Some(format!("{}: {}\n{lib_env}", lib.display(), lib.display())),
            },
            Unit {
                dir: "lib-00000000000000c2",
                file: "run-build-script-build-script-build",
                hash: RUN,
                deps: &[BUILD],
                depinfo: None,
            },
            Unit {
                dir: "lib-00000000000000c3",
                file: "build-script-build-script-build",
                hash: BUILD,
                deps: &[],
                depinfo: None,
            },
        ],
    );
}
fn workspace() -> Workspace {
    let temporary = tempfile::tempdir().unwrap();
    let root = fs::canonicalize(temporary.path()).unwrap().join("checkout");
    fs::create_dir(&root).unwrap();
    write(
        &root,
        "Cargo.toml",
        "[workspace]\nmembers = [\"app\", \"lib\"]\n",
    );
    write(&root, "Cargo.lock", "version = 4\n");
    write(&root, "app/Cargo.toml", "[package]\nname = \"app\"\n");
    write(&root, "app/src/main.rs", "fn main() {}\n");
    write(&root, "app/src/data dir/table.txt", "table\n");
    write(&root, "lib/Cargo.toml", "[package]\nname = \"lib\"\n");
    write(&root, "lib/build.rs", "fn main() {}\n");
    write(&root, "lib/src/lib.rs", "pub fn f() {}\n");
    write(&root, "lib/assets/read-by-build.txt", "asset\n");
    write(&root, "docs/notes.md", "notes\n");
    run_git(&root, &["init", "-q"]);
    run_git(&root, &["add", "-A"]);
    run_git(&root, &["commit", "-q", "-m", "fixture"]);
    let binary = root.join("out/cargo/debug/xtask");
    let main = root.join("app/src/main.rs");
    let table = root.join("app/src/data dir/table.txt");
    let lib = root.join("lib/src/../src/lib.rs");
    write(
        &root,
        "out/cargo/debug/xtask.d",
        &format!(
            "{}: {} {} {}\n\n{}:\n",
            binary.display(),
            main.display(),
            table.display().to_string().replace(' ', "\\ "),
            lib.display(),
            main.display()
        ),
    );
    write(&root, "out/cargo/debug/xtask", "executable\n");
    write_build_units(
        &root,
        &format!(
            "# env-dep:CARGO_MANIFEST_DIR={}\n# env-dep:CARGO_PKG_VERSION=0.1.0\n# env-dep:KAGIROI_FIXTURE_FLAG\n",
            root.join("app").display()
        ),
        "",
    );
    Workspace {
        _temporary: temporary,
        root,
    }
}

#[test]
fn the_manifest_lists_what_the_build_read_relative_to_the_checkout() {
    let w = workspace();
    let manifest = producer_manifest(&w.root, Profile::Debug).unwrap();
    assert_eq!(
        manifest["depinfo_files"],
        json!([
            "app/src/data dir/table.txt",
            "app/src/main.rs",
            "lib/src/lib.rs"
        ])
    );
    assert_eq!(
        manifest["package_manifests"],
        json!(["Cargo.toml", "app/Cargo.toml", "lib/Cargo.toml"])
    );
    assert_eq!(manifest["fixed_files"], json!(["Cargo.lock"]));
    assert_eq!(manifest["build_script_packages"], json!(["lib"]));
    assert_eq!(manifest["env"], json!(["KAGIROI_FIXTURE_FLAG"]));
    assert_eq!(manifest["location_env"], json!(["CARGO_MANIFEST_DIR"]));
    validate_manifest(&manifest).unwrap();
    // The executable may reach its build checkout through the variable at
    // run time: not shared. Only OUT_DIR (compile-time `include!`) is.
    assert_eq!(
        shareable(&manifest).unwrap_err(),
        "location_dependent_env:CARGO_MANIFEST_DIR"
    );
    let mut generated = manifest.clone();
    generated["location_env"] = json!(["OUT_DIR"]);
    shareable(&generated).unwrap();
    // A dep-info path outside the checkout makes the build unshareable.
    let depinfo = w.root.join("out/cargo/debug/xtask.d");
    let original = fs::read(&depinfo).unwrap();
    fs::write(
        &depinfo,
        format!(
            "{}: /etc/hosts\n",
            w.root.join("out/cargo/debug/xtask").display()
        ),
    )
    .unwrap();
    assert_eq!(
        producer_manifest(&w.root, Profile::Debug).unwrap_err(),
        "input_outside_checkout:/etc/hosts"
    );
    fs::write(&depinfo, &original).unwrap();
    fs::remove_file(w.root.join("Cargo.lock")).unwrap();
    assert_eq!(
        producer_manifest(&w.root, Profile::Debug).unwrap_err(),
        "input_cargo_lock_missing"
    );
}

/// A package manifest that exists but cannot be read is a refusal, not an
/// empty manifest without a `build =` key (which would drop its package).
#[test]
fn an_unreadable_package_manifest_is_refused_not_read_as_empty() {
    use std::os::unix::fs::PermissionsExt;
    let w = workspace();
    let manifest = w.root.join("app/Cargo.toml");
    fs::set_permissions(&manifest, fs::Permissions::from_mode(0o000)).unwrap();
    let refused = producer_manifest(&w.root, Profile::Debug).unwrap_err();
    fs::set_permissions(&manifest, fs::Permissions::from_mode(0o644)).unwrap();
    assert!(refused.starts_with("input_unreadable:"), "{refused}");
    producer_manifest(&w.root, Profile::Debug).unwrap();
}

/// Same inputs at another commit hash the same; any listed input, a tracked
/// file of a package with a build script, a Cargo configuration or a listed
/// variable's value changes the digest; an unlisted file does not.
#[test]
fn the_digest_follows_exactly_the_listed_inputs() {
    let w = workspace();
    let manifest = producer_manifest(&w.root, Profile::Debug).unwrap();
    let base_env = env(&[("HOME", "/var/empty")]);
    let digest_now = |e: &Env| digest(&w.root, &manifest, e, &git()).unwrap();
    let original = digest_now(&base_env);
    // Another commit that changes only an unlisted file: the same digest.
    write(&w.root, "docs/notes.md", "other notes\n");
    run_git(&w.root, &["commit", "-q", "-am", "docs only"]);
    assert_eq!(digest_now(&base_env), original);
    let mut seen = BTreeSet::from([original.clone()]);
    let mut changed = |label: &str, digest: String| {
        assert!(seen.insert(digest), "{label} did not change the digest");
    };
    write(&w.root, "app/src/main.rs", "fn main() { f(); }\n");
    changed("listed source", digest_now(&base_env));
    write(&w.root, "lib/assets/read-by-build.txt", "other asset\n");
    changed("build script package file", digest_now(&base_env));
    write(&w.root, "lib/assets/new.txt", "new\n");
    run_git(&w.root, &["add", "-A"]);
    changed(
        "new tracked file of a build script package",
        digest_now(&base_env),
    );
    write(&w.root, "Cargo.lock", "version = 4\n# other\n");
    changed("lock file", digest_now(&base_env));
    changed(
        "listed variable",
        digest_now(&env(&[
            ("HOME", "/var/empty"),
            ("KAGIROI_FIXTURE_FLAG", "1"),
        ])),
    );
    write(&w.root, ".cargo/config.toml", "[build]\njobs = 1\n");
    changed("checkout Cargo configuration", digest_now(&base_env));
    let home = w.root.parent().unwrap().join("home");
    write(&home, ".cargo/config.toml", "[net]\noffline = true\n");
    changed(
        "Cargo home configuration",
        digest_now(&env(&[("HOME", home.to_str().unwrap())])),
    );
    // An include cannot be observed: unshareable, with the reason.
    write(&w.root, ".cargo/config.toml", "include = [\"x.toml\"]\n");
    assert_eq!(
        digest(&w.root, &manifest, &base_env, &git()).unwrap_err(),
        "cargo_config_include_unobserved:checkout:.cargo/config.toml"
    );
    fs::remove_file(w.root.join(".cargo/config.toml")).unwrap();
    // A listed file that is a link out of the checkout is refused.
    let outside = w.root.parent().unwrap().join("outside.rs");
    fs::write(&outside, "fn main() {}\n").unwrap();
    fs::remove_file(w.root.join("app/src/main.rs")).unwrap();
    std::os::unix::fs::symlink(&outside, w.root.join("app/src/main.rs")).unwrap();
    assert_eq!(
        digest(&w.root, &manifest, &base_env, &git()).unwrap_err(),
        "input_outside_checkout:app/src/main.rs"
    );
    // A manifest that is not exactly the recorded form hashes nothing.
    let mut bad = manifest.clone();
    bad["depinfo_files"] = json!(["../escape.rs"]);
    assert!(digest(&w.root, &bad, &base_env, &git()).is_err());
    let _ = fs::set_permissions(&outside, fs::Permissions::from_mode(0o600));
}

/// Cargo builds a package's `build.rs` as soon as it exists, without any
/// manifest change. A script added to a package that had none when the
/// producer built (here `app`, and the workspace root) must change the
/// digest computed with the producer's manifest, so the consumer misses
/// instead of placing the executable built without it.
#[test]
fn a_build_script_added_where_the_producer_had_none_changes_the_digest() {
    let w = workspace();
    let manifest = producer_manifest(&w.root, Profile::Debug).unwrap();
    assert_eq!(manifest["build_script_packages"], json!(["lib"]));
    let base_env = env(&[("HOME", "/var/empty")]);
    let digest_now = || digest(&w.root, &manifest, &base_env, &git()).unwrap();
    let original = digest_now();
    write(&w.root, "app/build.rs", "fn main() {}\n");
    run_git(&w.root, &["add", "-A"]);
    run_git(&w.root, &["commit", "-q", "-m", "app build script"]);
    let with_app_script = digest_now();
    assert_ne!(
        with_app_script, original,
        "added app/build.rs was not an input"
    );
    write(
        &w.root,
        "app/build.rs",
        "fn main() { println!(\"cargo:rustc-cfg=x\"); }\n",
    );
    assert_ne!(
        digest_now(),
        with_app_script,
        "edited app/build.rs was not an input"
    );
    fs::remove_file(w.root.join("app/build.rs")).unwrap();
    assert_eq!(digest_now(), original, "absence must hash as before");
    write(&w.root, "build.rs", "fn main() {}\n");
    assert_ne!(
        digest_now(),
        original,
        "added root build.rs was not an input"
    );
}

/// The variables are read from exactly the units of the build that produced
/// the executable: a unit that only shares the target directory (a `cargo
/// test` unit recording `CARGO_MANIFEST_DIR`) changes neither the identity
/// nor whether it may be shared; a unit of the build's own chain that records
/// it makes the build unshareable; a chain that cannot be resolved exactly is
/// a typed reason, never a guess.
#[test]
fn only_the_units_of_the_producer_build_are_read() {
    let w = workspace();
    let root = &w.root;
    let unit_env = "# env-dep:CARGO_PKG_NAME=app\n# env-dep:KAGIROI_FIXTURE_FLAG\n";
    write_build_units(root, unit_env, "");
    let base_env = env(&[("HOME", "/var/empty")]);
    let identity = || producer(root, Profile::Debug, &base_env, &git());
    let own = identity().unwrap();
    assert_eq!(own.manifest["location_env"], json!([]));
    assert_eq!(own.manifest["env"], json!(["KAGIROI_FIXTURE_FLAG"]));
    shareable(&own.manifest).unwrap();
    let units = producer_units(root, Profile::Debug).unwrap();
    assert_eq!(
        units,
        vec![
            root.join("out/cargo/debug/deps/lib-00000000000000c1.d"),
            root.join("out/cargo/debug/deps/xtask-00000000000000b1.d"),
        ]
    );
    // A test unit of the same package in the same target directory records
    // CARGO_MANIFEST_DIR and another variable: not this build's unit.
    let stray_env = format!(
        "# env-dep:CARGO_MANIFEST_DIR={}\n# env-dep:KAGIROI_TEST_ONLY\n",
        root.join("app").display()
    );
    write_units(
        root,
        &[Unit {
            dir: "app-00000000000000d1",
            file: "test-bin-xtask",
            hash: 0xd1,
            deps: &[LIB],
            depinfo: None,
        }],
    );
    write(
        root,
        "out/cargo/debug/deps/xtask-00000000000000d1.d",
        &format!("x: {}\n{stray_env}", root.join("app/src/main.rs").display()),
    );
    // A stale bin unit whose output is other bytes is not the executable's.
    write(
        root,
        "out/cargo/debug/deps/xtask-00000000000000e1",
        "stale\n",
    );
    write_units(
        root,
        &[Unit {
            dir: "app-00000000000000e1",
            file: "bin-xtask",
            hash: 0xe1,
            deps: &[0xd1],
            depinfo: Some(format!("x: x\n{stray_env}")),
        }],
    );
    fs::write(
        root.join("out/cargo/debug/deps/xtask-00000000000000e1"),
        "stale\n",
    )
    .unwrap();
    // The same library built with another feature set (another unit hash)
    // records it, and an older build left a dep-info with no unit record.
    write_units(
        root,
        &[Unit {
            dir: "lib-00000000000000f1",
            file: "lib-lib",
            hash: 0xf1,
            deps: &[],
            depinfo: Some(format!("x: x\n{stray_env}")),
        }],
    );
    write(
        root,
        "out/cargo/debug/deps/lib-0000000000000099.d",
        &format!("x: x\n{stray_env}"),
    );
    assert_eq!(identity().unwrap(), own);
    shareable(&identity().unwrap().manifest).unwrap();
    // The same variable recorded by a unit of the build's own chain: listed,
    // and the build is not shared.
    write_build_units(root, unit_env, &stray_env);
    let recorded = identity().unwrap();
    assert_eq!(
        recorded.manifest["location_env"],
        json!(["CARGO_MANIFEST_DIR"])
    );
    assert_eq!(
        recorded.manifest["env"],
        json!(["KAGIROI_FIXTURE_FLAG", "KAGIROI_TEST_ONLY"])
    );
    assert_eq!(
        shareable(&recorded.manifest).unwrap_err(),
        "location_dependent_env:CARGO_MANIFEST_DIR"
    );
    write_build_units(root, unit_env, "");
    assert_eq!(identity().unwrap(), own);
    // Fail closed: a dependency unit that is gone, a missing dep-info, two
    // bin units with the executable's bytes, no bin unit at all.
    let fingerprints = root.join("out/cargo/debug/.fingerprint");
    fs::rename(
        fingerprints.join("lib-00000000000000c3"),
        root.join("parked"),
    )
    .unwrap();
    assert_eq!(
        producer_units(root, Profile::Debug).unwrap_err(),
        "input_unit_unresolved:lib-00000000000000c2/run-build-script-build-script-build:dep"
    );
    assert!(
        producer_manifest(root, Profile::Debug)
            .unwrap_err()
            .starts_with("input_unit_unresolved:")
    );
    fs::rename(
        root.join("parked"),
        fingerprints.join("lib-00000000000000c3"),
    )
    .unwrap();
    let lib_depinfo = root.join("out/cargo/debug/deps/lib-00000000000000c1.d");
    fs::rename(&lib_depinfo, root.join("parked.d")).unwrap();
    assert_eq!(
        producer_units(root, Profile::Debug).unwrap_err(),
        "input_unit_depinfo_missing:lib-00000000000000c1/lib-lib"
    );
    fs::rename(root.join("parked.d"), &lib_depinfo).unwrap();
    fs::copy(
        root.join("out/cargo/debug/xtask"),
        root.join("out/cargo/debug/deps/xtask-00000000000000e1"),
    )
    .unwrap();
    assert_eq!(
        producer_units(root, Profile::Debug).unwrap_err(),
        "input_unit_ambiguous:bin"
    );
    fs::write(root.join("out/cargo/debug/xtask"), "rebuilt elsewhere\n").unwrap();
    assert_eq!(
        producer_units(root, Profile::Debug).unwrap_err(),
        "input_unit_unresolved:bin"
    );
}

/// A build in which nothing recompiles (every unit fresh: Cargo only checks
/// the records, so they and their dep-info keep their older times) selects
/// the same units as the build that compiled them; so does one in which only
/// the bin unit recompiled and its dependency stayed fresh. File times play
/// no part.
#[test]
fn fresh_units_are_selected_like_rebuilt_ones() {
    let w = workspace();
    let root = &w.root;
    let unit_env = "# env-dep:KAGIROI_FIXTURE_FLAG\n";
    write_build_units(root, unit_env, "# env-dep:KAGIROI_LIB_FLAG\n");
    let base_env = env(&[("HOME", "/var/empty")]);
    let built = producer(root, Profile::Debug, &base_env, &git()).unwrap();
    let units = producer_units(root, Profile::Debug).unwrap();
    assert_eq!(units.len(), 2);
    assert_eq!(
        built.manifest["env"],
        json!(["KAGIROI_FIXTURE_FLAG", "KAGIROI_LIB_FLAG"])
    );
    // Every record a day older than the executable (a no-op rebuild).
    let old = std::time::SystemTime::now() - std::time::Duration::from_secs(86_400);
    let target = root.join("out/cargo/debug");
    let mut stack = vec![target.join(".fingerprint"), target.join("deps")];
    while let Some(path) = stack.pop() {
        if path.is_dir() {
            stack.extend(fs::read_dir(&path).unwrap().map(|e| e.unwrap().path()));
        } else {
            fs::File::options()
                .write(true)
                .open(&path)
                .unwrap()
                .set_modified(old)
                .unwrap();
        }
    }
    assert_eq!(producer_units(root, Profile::Debug).unwrap(), units);
    assert_eq!(
        producer(root, Profile::Debug, &base_env, &git()).unwrap(),
        built
    );
    // Only the bin unit recompiled (a new executable, its unit rewritten);
    // the library unit stayed fresh and is still read.
    write(root, "out/cargo/debug/xtask", "executable, rebuilt\n");
    write_build_units(root, unit_env, "# env-dep:KAGIROI_LIB_FLAG\n");
    fs::File::options()
        .write(true)
        .open(target.join("deps/lib-00000000000000c1.d"))
        .unwrap()
        .set_modified(old)
        .unwrap();
    assert_eq!(producer_units(root, Profile::Debug).unwrap(), units);
    assert_eq!(
        producer(root, Profile::Debug, &base_env, &git())
            .unwrap()
            .manifest["env"],
        json!(["KAGIROI_FIXTURE_FLAG", "KAGIROI_LIB_FLAG"])
    );
}

#[test]
fn a_per_unit_producer_does_not_resolve_dependencies_from_the_legacy_layout() {
    let w = workspace();
    let root = &w.root;
    write_build_units(root, "", "");
    let profile = root.join("out/cargo/debug");
    for (package, hash) in [
        ("app", "00000000000000b1"),
        ("lib", "00000000000000c1"),
        ("lib", "00000000000000c2"),
        ("lib", "00000000000000c3"),
    ] {
        let destination = profile.join(format!("build/{package}/{hash}/fingerprint"));
        fs::create_dir_all(&destination).unwrap();
        for source in fs::read_dir(profile.join(format!(".fingerprint/{package}-{hash}"))).unwrap()
        {
            let source = source.unwrap();
            fs::copy(source.path(), destination.join(source.file_name())).unwrap();
        }
    }
    let bin = profile.join("build/app/00000000000000b1/out");
    fs::create_dir(&bin).unwrap();
    fs::copy(profile.join("xtask"), bin.join("xtask")).unwrap();
    fs::copy(
        profile.join("deps/xtask-00000000000000b1.d"),
        bin.join("xtask.d"),
    )
    .unwrap();
    fs::write(profile.join("deps/xtask-00000000000000b1"), "older binary").unwrap();
    let lib = profile.join("build/lib/00000000000000c1/out");
    fs::create_dir(&lib).unwrap();
    fs::copy(
        profile.join("deps/lib-00000000000000c1.d"),
        lib.join("lib-00000000000000c1.d"),
    )
    .unwrap();
    assert_eq!(
        producer_units(root, Profile::Debug).unwrap(),
        vec![bin.join("xtask.d"), lib.join("lib-00000000000000c1.d")]
    );
    fs::rename(
        profile.join("build/lib/00000000000000c1/fingerprint"),
        root.join("parked-fingerprint"),
    )
    .unwrap();
    assert_eq!(
        producer_units(root, Profile::Debug).unwrap_err(),
        "input_unit_unresolved:app/00000000000000b1/bin-xtask:dep"
    );
}

/// Real Cargo: it runs `cargo build` and `cargo test --no-run` of a two-crate
/// workspace (about a second). Cargo's own
/// records of a normal build, of an all-fresh rebuild and of a rebuild of the
/// bin unit alone select the same dependency unit; `cargo test` units and a
/// unit of the library with another feature, both recording
/// CARGO_MANIFEST_DIR, change neither the identity nor whether it may be
/// shared; the variable read by the library the executable links makes the
/// build unshareable.
#[test]
fn real_cargo_records_select_exactly_the_producer_units() {
    let cargo = PathBuf::from(std::env::var_os("CARGO").expect("CARGO is set by cargo test"));
    let rustc = cargo.with_file_name("rustc");
    let temporary = tempfile::tempdir().unwrap();
    let root = fs::canonicalize(temporary.path()).unwrap().join("checkout");
    fs::create_dir(&root).unwrap();
    write(
        &root,
        "Cargo.toml",
        "[workspace]\nmembers = [\"xtask\", \"dep\"]\nresolver = \"2\"\n",
    );
    write(
        &root,
        "xtask/Cargo.toml",
        "[package]\nname = \"xtask\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[dependencies]\ndep = { path = \"../dep\" }\n",
    );
    let main = "fn main() { println!(\"{}\", dep::f()); }\n#[cfg(test)]\nmod t { #[test] fn m() { let _ = env!(\"CARGO_MANIFEST_DIR\"); } }\n";
    write(&root, "xtask/src/main.rs", main);
    write(
        &root,
        "dep/Cargo.toml",
        "[package]\nname = \"dep\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[features]\nextra = []\n",
    );
    let lib = "pub fn f() -> u32 { 1 }\n#[cfg(feature = \"extra\")]\npub const D: &str = env!(\"CARGO_MANIFEST_DIR\");\n#[cfg(test)]\nmod t { #[test] fn m() { let _ = env!(\"CARGO_MANIFEST_DIR\"); } }\n";
    write(&root, "dep/src/lib.rs", lib);
    run_git(&root, &["init", "-q"]);
    let cargo_run = |args: &[&str]| {
        let output = std::process::Command::new(&cargo)
            .args(args)
            .arg("--offline")
            .current_dir(&root)
            .env("CARGO_TARGET_DIR", root.join("out/cargo"))
            .env("RUSTC", &rustc)
            .env("CARGO_INCREMENTAL", "0")
            .env_remove("RUSTC_WRAPPER")
            .env_remove("RUSTC_WORKSPACE_WRAPPER")
            .env_remove("RUSTFLAGS")
            .env_remove("CARGO_ENCODED_RUSTFLAGS")
            .env_remove("CARGO_BUILD_TARGET")
            .output()
            .unwrap();
        assert!(output.status.success(), "{args:?}: {output:?}");
        String::from_utf8_lossy(&output.stderr).into_owned()
    };
    let producer_build = || cargo_run(&["build", "--package", "xtask", "--bin", "xtask"]);
    let base_env = env(&[("HOME", "/var/empty")]);
    let identity = || producer(&root, Profile::Debug, &base_env, &git()).unwrap();
    let selected = || {
        producer_units(&root, Profile::Debug)
            .unwrap()
            .into_iter()
            .map(|p| p.file_name().unwrap().to_string_lossy().into_owned())
            .collect::<Vec<_>>()
    };
    let recording = || {
        let profile = root.join("out/cargo/debug");
        let output_directories: BTreeSet<_> = unit_entries(&profile)
            .unwrap()
            .into_iter()
            .map(|(layout, _, fingerprints)| match layout {
                UnitLayout::Legacy => profile.join("deps"),
                UnitLayout::PerUnit => fingerprints.parent().unwrap().join("out"),
            })
            .collect();
        output_directories
            .into_iter()
            .filter_map(|dir| optional_directory(&dir).unwrap())
            .flatten()
            .map(|e| e.unwrap().path())
            .filter(|p| p.extension().is_some_and(|e| e == "d"))
            .filter(|p| {
                fs::read_to_string(p)
                    .unwrap()
                    .contains("# env-dep:CARGO_MANIFEST_DIR")
            })
            .count()
    };
    // 1. A normal producer build: the bin unit and the library it links.
    let log = producer_build();
    assert!(log.contains("Compiling dep"), "{log}");
    let units = selected();
    assert_eq!(units.len(), 2, "{units:?}");
    assert!(units.iter().any(|u| u.starts_with("dep-")), "{units:?}");
    assert!(
        units
            .iter()
            .any(|u| u == "xtask.d" || u.starts_with("xtask-")),
        "{units:?}"
    );
    let built = identity();
    shareable(&built.manifest).unwrap();
    // All fresh: nothing recompiles, the same units.
    let log = producer_build();
    assert!(!log.contains("Compiling"), "{log}");
    assert_eq!(selected(), units);
    assert_eq!(identity(), built);
    // Only the bin unit recompiles; the library stays fresh and is read.
    write(&root, "xtask/src/main.rs", &format!("// changed\n{main}"));
    let log = producer_build();
    assert!(
        log.contains("Compiling xtask") && !log.contains("Compiling dep"),
        "{log}"
    );
    assert_eq!(selected(), units);
    let rebuilt = identity();
    assert_eq!(rebuilt.manifest["env"], built.manifest["env"]);
    assert_eq!(rebuilt.manifest["location_env"], json!([]));
    // 2. Test units and another feature of the library, both recording
    // CARGO_MANIFEST_DIR, in the same deps directory: not this build's.
    assert_eq!(recording(), 0);
    cargo_run(&["test", "--no-run"]);
    cargo_run(&["build", "--package", "dep", "--features", "extra"]);
    assert!(recording() >= 3, "test units and the extra-feature unit");
    assert_eq!(selected(), units);
    assert_eq!(identity(), rebuilt);
    shareable(&identity().manifest).unwrap();
    // 3. The library the executable links reads it: not shared.
    write(
        &root,
        "dep/src/lib.rs",
        &format!("{lib}pub const HERE: &str = env!(\"CARGO_MANIFEST_DIR\");\n"),
    );
    producer_build();
    let reading = identity();
    assert_eq!(
        reading.manifest["location_env"],
        json!(["CARGO_MANIFEST_DIR"])
    );
    assert_eq!(
        shareable(&reading.manifest).unwrap_err(),
        "location_dependent_env:CARGO_MANIFEST_DIR"
    );
}
