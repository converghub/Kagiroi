//! PrebuiltXtaskProducerInputsV1 over real v1 publications (the v1 publisher
//! of `prebuilt_tests.rs`) and, where this host has the account Rustup proxy
//! and Xcode tools, one real observation. Not Cargo execution, containment
//! or acceptance evidence.
use super::*;
use crate::prebuilt::tests::{A, B, Fixture, SA, SB, genesis, toolchain};
use std::time::Instant;

fn record(terminal: &Path) -> Value {
    serde_json::from_slice(&fs::read(terminal.with_file_name(RECORD)).unwrap()).unwrap()
}

#[test]
fn sealed_inputs_bind_the_current_producer_and_are_never_replaced() {
    let mut fixture = Fixture::new();
    let root = fixture.root.clone();
    let terminal = fixture.produce(A, SA, &toolchain("a"));
    assert_eq!(
        read(&root, &terminal, Profile::Debug).unwrap(),
        toolchain("a")
    );
    let sealed = record(&terminal);
    assert_eq!(sealed["schema"], SCHEMA);
    assert_eq!(sealed["toolchain_digest"], toolchain("a").digest());
    assert_eq!(sealed["observed"], OBSERVED);
    assert_eq!(
        sealed["producer"]["source_generation"],
        format!("sha256:{SA}")
    );
    assert_eq!(sealed["role"], "diagnostic_fallback");
    assert_eq!(sealed["acceptance_eligible"], false);
    let path = terminal.with_file_name(RECORD);
    assert_eq!(fs::metadata(&path).unwrap().mode() & 0o7777, 0o600);
    let original = fs::read(&path).unwrap();
    // Another observation never replaces the sealed one.
    assert!(
        seal(
            &root,
            &terminal,
            Profile::Debug,
            &toolchain("b"),
            &mut || Ok(())
        )
        .is_err()
    );
    assert_eq!(fs::read(&path).unwrap(), original);
    // A fenced owner seals nothing.
    let mut other = Fixture::new();
    let other_terminal = other.publish(A, SA, genesis());
    let refused = seal(
        &other.root,
        &other_terminal,
        Profile::Debug,
        &toolchain("a"),
        &mut || Err(io::Error::other("fixture owner fence")),
    );
    assert!(refused.is_err());
    assert!(!other_terminal.with_file_name(RECORD).exists());
    // Rebound fields no longer bind the producer.
    for (pointer, value) in [
        ("/producer/lease_epoch", json!(99)),
        ("/producer/binary_size", json!(1)),
        (
            "/producer/semantic_env_digest",
            json!(fsio::sha256_label(b"x")),
        ),
        ("/toolchain_digest", json!(toolchain("b").digest())),
        ("/acceptance_eligible", json!(true)),
    ] {
        let mut changed = sealed.clone();
        *changed.pointer_mut(pointer).unwrap() = value;
        fs::write(&path, data::encode(&changed)).unwrap();
        assert!(read(&root, &terminal, Profile::Debug).is_err(), "{pointer}");
    }
    fs::write(&path, &original).unwrap();
    read(&root, &terminal, Profile::Debug).unwrap();
    // A later producer of the checkout makes this one not current: its
    // inputs are no longer readable as the current producer's, and an
    // inputs record cannot be sealed for it any more.
    let later = fixture.publish(B, SB, genesis());
    assert!(read(&root, &terminal, Profile::Debug).is_err());
    assert!(
        seal(&root, &later, Profile::Debug, &toolchain("a"), &mut || Ok(
            ()
        ))
        .is_ok()
    );
    let mut stale = Fixture::new();
    let first = stale.publish(A, SA, genesis());
    stale.publish(B, SB, genesis());
    assert!(
        seal(
            &stale.root,
            &first,
            Profile::Debug,
            &toolchain("a"),
            &mut || Ok(())
        )
        .is_err()
    );
    assert!(!first.with_file_name(RECORD).exists());
}

/// The checkout pin's toolchain as the producer child would resolve it.
#[test]
fn observation_of_this_host_rechecks_and_refuses_overrides() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(2)
        .unwrap();
    let Ok(home) = crate::cargo_tool::account_home() else {
        return;
    };
    if !Path::new("/usr/bin/xcrun").exists() || !home.join(".cargo/bin/cargo").exists() {
        // No account Rustup proxy or Xcode tools on this host.
        return;
    }
    let env: Env = vec![
        (
            b"PATH".to_vec(),
            format!("{}/.cargo/bin:/usr/bin:/bin", home.display()).into_bytes(),
        ),
        (b"HOME".to_vec(), home.as_os_str().as_bytes().to_vec()),
    ];
    let interrupt = AtomicI32::new(0);
    let started = Instant::now();
    let observed = observe(root, &env, &interrupt).unwrap();
    let observed_ms = started.elapsed().as_millis();
    let started = Instant::now();
    recheck(&observed).unwrap();
    let recheck_ms = started.elapsed().as_millis();
    let value = observed.toolchain().value();
    eprintln!(
        "prebuilt_inputs_observation_ms={observed_ms} recheck_ms={recheck_ms} sysroot_files={} witness_paths={}",
        value["sysroot"]["files"],
        observed.witness.0.len()
    );
    let pin = fs::read_to_string(root.join("rust-toolchain.toml")).unwrap();
    let channel = pin
        .lines()
        .find_map(|line| line.trim().strip_prefix("channel = "))
        .unwrap()
        .trim_matches('"')
        .to_string();
    assert!(
        Path::new(observed.toolchain().sysroot())
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|name| name == channel || name.starts_with(&format!("{channel}-"))),
        "{value}"
    );
    assert!(
        value["host_triple"]
            .as_str()
            .unwrap()
            .starts_with(std::env::consts::ARCH),
        "{value}"
    );
    assert_eq!(&Toolchain::from_value(value).unwrap(), observed.toolchain());
    // Every hashed file and every resolved directory or link is witnessed.
    for field in ["rustc", "cargo", "sysroot", "apple_sdk", "linker"] {
        assert!(
            observed.witness.0.iter().any(|(f, _, _)| *f == field),
            "{field}"
        );
    }
    // A child that would use another compiler or linker is not observed.
    for (name, value, reason) in [
        ("RUSTC", "/usr/bin/false", "toolchain_override"),
        ("RUSTC_WRAPPER", "/usr/bin/env", "toolchain_override"),
        ("RUSTUP_TOOLCHAIN", "stable", "toolchain_override"),
        (
            "CARGO_TARGET_AARCH64_APPLE_DARWIN_LINKER",
            "/usr/bin/false",
            "linker_override",
        ),
        ("RUSTFLAGS", "-C linker=/usr/bin/false", "linker_override"),
    ] {
        let mut overridden = env.clone();
        overridden.push((name.as_bytes().to_vec(), value.as_bytes().to_vec()));
        assert_eq!(
            match observe(root, &overridden, &interrupt).unwrap_err() {
                ObserveFailure::Unobservable(reason) => reason,
                other => panic!("override fails before a child: {other:?}"),
            },
            format!("prebuilt_inputs_unobservable:{reason}"),
            "{name}"
        );
    }
}

/// The post-build recheck refuses an in-place write, a replacement, a new
/// directory entry and a retargeted link of anything the observation read.
#[test]
fn recheck_refuses_any_changed_observed_path() {
    for case in 0..4 {
        let temporary = tempfile::tempdir().unwrap();
        let root = fs::canonicalize(temporary.path()).unwrap();
        let lib = root.join("lib");
        fs::create_dir(&lib).unwrap();
        let driver = lib.join("librustc_driver.dylib");
        fs::write(&driver, b"driver bytes").unwrap();
        fs::create_dir(root.join("sdk-a")).unwrap();
        fs::create_dir(root.join("sdk-b")).unwrap();
        let sdk = root.join("MacOSX.sdk");
        std::os::unix::fs::symlink("sdk-a", &sdk).unwrap();
        let mut witness = Witness::default();
        witness.entry("sysroot", &lib).unwrap();
        let file = witness.file("rustc", &driver).unwrap();
        assert_eq!(file["sha256"], fsio::sha256_label(b"driver bytes"));
        witness.entry("apple_sdk", &sdk).unwrap();
        let observed = Observation {
            toolchain: toolchain("a"),
            witness,
        };
        recheck(&observed).unwrap();
        crate::test_files::next_file_time();
        let expected = match case {
            0 => {
                // Same size, same inode, other bytes.
                fs::write(&driver, b"driver BYTES").unwrap();
                "rustc"
            }
            1 => {
                let replacement = lib.join(".replacement");
                fs::write(&replacement, b"driver bytes").unwrap();
                fs::rename(&replacement, &driver).unwrap();
                "sysroot"
            }
            2 => {
                fs::write(lib.join("libstd-new.rlib"), b"new").unwrap();
                "sysroot"
            }
            3 => {
                fs::remove_file(&sdk).unwrap();
                std::os::unix::fs::symlink("sdk-b", &sdk).unwrap();
                "apple_sdk"
            }
            _ => unreachable!(),
        };
        assert_eq!(
            recheck(&observed),
            Err(format!("prebuilt_inputs_changed:{expected}")),
            "case {case}"
        );
    }
}
