//! The refusal of a caller's compiler settings, over a private checkout and
//! Cargo home. No compiler runs here.
use super::*;
use std::os::unix::ffi::OsStrExt;
use std::time::Duration;

fn env(items: &[(&str, &str)]) -> Env {
    items
        .iter()
        .map(|(k, v)| (k.as_bytes().to_vec(), v.as_bytes().to_vec()))
        .collect()
}

/// An empty wrapper variable is no wrapper; every named one is refused, also
/// when a raw environment repeats the name.
#[test]
fn every_ambient_compiler_wrapper_is_refused() {
    let base = env(&[
        ("PATH", "/usr/bin:/bin"),
        ("RUSTFLAGS", "--cfg x"),
        ("RUSTC_WRAPPER", ""),
    ]);
    assert_eq!(admit_request_env(&base), Ok(()));
    for key in WRAPPER_ENV {
        let mut wrapped = base.clone();
        wrapped.push((key.as_bytes().to_vec(), b"/usr/bin/sccache".to_vec()));
        assert_eq!(
            admit_request_env(&wrapped),
            Err(Refusal::AmbientWrapper(*key))
        );
    }
}

/// The compiler itself is fixed like the wrapper. `RUSTC`,
/// `CARGO_BUILD_RUSTC` and Cargo config `build.rustc*` keys are refused; an
/// unobservable config is refused, never read as "no override".
#[test]
fn compiler_overrides_in_environment_and_cargo_config_are_refused() {
    let temporary = tempfile::tempdir().unwrap();
    let base = fs::canonicalize(temporary.path()).unwrap();
    let root = base.join("checkout");
    let home = base.join("cargo-home");
    fs::create_dir_all(root.join(".cargo")).unwrap();
    fs::create_dir_all(&home).unwrap();
    let clean = env(&[
        ("PATH", "/usr/bin:/bin"),
        ("CARGO_HOME", home.to_str().unwrap()),
        ("RUSTC", ""),
    ]);
    assert_eq!(refuse_compiler_override(&root, &clean), Ok(()));
    for key in COMPILER_ENV {
        let mut changed = clean.clone();
        changed.push((key.as_bytes().to_vec(), b"/usr/bin/false".to_vec()));
        assert_eq!(
            refuse_compiler_override(&root, &changed),
            Err(Refusal::CompilerOverride((*key).into()))
        );
    }
    fs::write(
        root.join(".cargo/config.toml"),
        "[build]\ntarget-dir = \"out\"\nrustc = \"/opt/other/rustc\"\n",
    )
    .unwrap();
    assert_eq!(
        refuse_compiler_override(&root, &clean),
        Err(Refusal::CompilerOverride("build.rustc".into()))
    );
    fs::remove_file(root.join(".cargo/config.toml")).unwrap();
    fs::write(
        home.join("config.toml"),
        "build.rustc-wrapper = \"sccache\"\n",
    )
    .unwrap();
    assert_eq!(
        refuse_compiler_override(&root, &clean),
        Err(Refusal::CompilerOverride("build.rustc-wrapper".into()))
    );
    fs::write(home.join("config.toml"), vec![0xff, 0xfe]).unwrap();
    assert_eq!(
        refuse_compiler_override(&root, &clean),
        Err(Refusal::CargoConfigUnobservable)
    );
    fs::remove_file(home.join("config.toml")).unwrap();

    for (text, expected) in [
        (
            "[build]\nrustc-workspace-wrapper = \"x\"\n",
            Ok(Some("build.rustc-workspace-wrapper")),
        ),
        ("[ build ]\n\"rustc\" = \"x\"\n", Ok(Some("build.rustc"))),
        ("build = { rustc = \"x\" }\n", Ok(Some("build.rustc"))),
        (
            "include = \"other.toml\"\n",
            Err(Refusal::CargoConfigUnobservable),
        ),
        (
            "[target.x86_64-unknown-none]\nrustc = \"x\"\nrustflags = [\"--cfg\", 'a=\"b\"']\n",
            Ok(None),
        ),
        ("[alias]\nxt = \"run --package xtask --\"\n", Ok(None)),
    ] {
        assert_eq!(cargo_config_compiler_key(text), expected, "{text}");
    }
    // The checkout's own Cargo config replaces nothing.
    let checkout = Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(2)
        .unwrap();
    let own = fs::read_to_string(checkout.join(".cargo/config.toml")).unwrap();
    assert_eq!(cargo_config_compiler_key(&own), Ok(None));
}

fn mkfifo(path: &Path) {
    let raw = std::ffi::CString::new(path.as_os_str().as_bytes()).unwrap();
    // SAFETY: `raw` is a valid NUL-terminated path for the call.
    assert_eq!(unsafe { libc::mkfifo(raw.as_ptr(), 0o600) }, 0);
}

/// A Cargo config that is a FIFO, too large or a dangling link is
/// unobservable, not absent, and never blocks the broker.
#[test]
fn a_cargo_config_is_read_once_bounded_and_never_blocks_on_a_fifo() {
    let temporary = tempfile::tempdir().unwrap();
    let base = fs::canonicalize(temporary.path()).unwrap();
    let root = base.join("checkout");
    let home = base.join("cargo-home");
    fs::create_dir_all(root.join(".cargo")).unwrap();
    fs::create_dir_all(&home).unwrap();
    let clean = env(&[("CARGO_HOME", home.to_str().unwrap())]);
    mkfifo(&root.join(".cargo/config.toml"));
    let started = std::time::Instant::now();
    assert_eq!(
        refuse_compiler_override(&root, &clean),
        Err(Refusal::CargoConfigUnobservable)
    );
    assert!(started.elapsed() < Duration::from_secs(5));
    fs::remove_file(root.join(".cargo/config.toml")).unwrap();
    fs::write(home.join("config.toml"), vec![b'#'; (1 << 20) + 1]).unwrap();
    assert_eq!(
        refuse_compiler_override(&root, &clean),
        Err(Refusal::CargoConfigUnobservable)
    );
    fs::remove_file(home.join("config.toml")).unwrap();
    std::os::unix::fs::symlink(base.join("absent.toml"), home.join("config")).unwrap();
    assert_eq!(
        refuse_compiler_override(&root, &clean),
        Err(Refusal::CargoConfigUnobservable)
    );
}

/// The Cargo config check must read keys as Cargo's TOML parser does. Quoted
/// keys with escapes and literal strings name the same key; a value that
/// merely contains "rustc" names nothing; input that does not parse is
/// unobservable, never "no override".
#[test]
fn cargo_config_keys_are_read_as_toml_like_cargo_reads_them() {
    let refused = |key: &'static str| Ok(Some(key));
    let mut mismatches = Vec::new();
    for (text, expected) in [
        ("[build]\nrustc = \"/opt/rustc\"\n", refused("build.rustc")),
        (
            "[\"\\u0062uild\"]\nrustc = \"/opt/rustc\"\n",
            refused("build.rustc"),
        ),
        (
            "['build']\nrustc = \"/opt/rustc\"\n",
            refused("build.rustc"),
        ),
        (
            "[build]\n\"rustc\\u002Dwrapper\" = \"sccache\"\n",
            refused("build.rustc-wrapper"),
        ),
        (
            "[build]\n'rustc-workspace-wrapper' = \"w\"\n",
            refused("build.rustc-workspace-wrapper"),
        ),
        ("build.\"rustc\" = \"/opt/rustc\"\n", refused("build.rustc")),
        (
            "\"include\" = [\"other.toml\"]\n",
            Err(Refusal::CargoConfigUnobservable),
        ),
        ("build = { target-dir = \"out/rustc-cache\" }\n", Ok(None)),
        (
            "[build]\ntarget-dir = \"out\"\n# rustc = \"/opt/rustc\"\n",
            Ok(None),
        ),
        ("[env]\nNOTE = \"build.rustc = x\"\n", Ok(None)),
        (
            "this is = = not toml\n",
            Err(Refusal::CargoConfigUnobservable),
        ),
        (
            "[build\nrustc = \"/opt/rustc\"\n",
            Err(Refusal::CargoConfigUnobservable),
        ),
    ] {
        let actual = cargo_config_compiler_key(text);
        if actual != expected {
            mismatches.push(format!("{text:?}: expected {expected:?}, got {actual:?}"));
        }
    }
    // Every case is reported, so a regression names all misses at once.
    assert!(mismatches.is_empty(), "{}", mismatches.join("\n"));
}

/// Cargo's `[env]` hands its entries to build scripts and rustc invocations:
/// a compiler or wrapper variable there is refused with or without `force`.
/// A `build` or `env` value that is not a table is unobservable.
#[test]
fn cargo_config_env_entries_that_replace_the_compiler_are_refused() {
    for (text, expected) in [
        (
            "[env]\nRUSTC = { value = \"/opt/rustc\", force = true }\n",
            Ok(Some("env.RUSTC")),
        ),
        (
            "[env]\nRUSTC_WRAPPER = \"sccache\"\n",
            Ok(Some("env.RUSTC_WRAPPER")),
        ),
        (
            "env.CARGO_BUILD_RUSTC_WORKSPACE_WRAPPER = \"w\"\n",
            Ok(Some("env.CARGO_BUILD_RUSTC_WORKSPACE_WRAPPER")),
        ),
        (
            "[env]\nTMPDIR = { value = \"/tmp\", force = true }\n",
            Ok(None),
        ),
        ("build = \"rustc\"\n", Err(Refusal::CargoConfigUnobservable)),
        ("env = 1\n", Err(Refusal::CargoConfigUnobservable)),
        (
            "[build]\nrustc = 1\n[build]\n",
            Err(Refusal::CargoConfigUnobservable),
        ),
    ] {
        assert_eq!(cargo_config_compiler_key(text), expected, "{text}");
    }
}
