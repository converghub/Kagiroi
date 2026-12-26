//! Dependency preparation (#138 M2, shared area #195) on synthetic crates and
//! a synthetic registry cache under a temporary cargo home, with the shared
//! areas root in the same temporary directory. Nothing here reads the host
//! cargo home. Diagnostics only (`acceptance_eligible=false`).
use super::*;
use std::os::unix::fs::{PermissionsExt, symlink};

const SENTINEL: &str = "KAGIROI-SENTINEL-HOST-CARGO-CREDENTIAL";

struct Fixture {
    _temp: tempfile::TempDir,
    root: PathBuf,
    cargo_home: PathBuf,
    cache: PathBuf,
    /// The shared areas root (made by the first preparation).
    shared: PathBuf,
    /// The agent's and the verification's cargo homes.
    homes: Vec<PathBuf>,
}

/// Makes a tree writable again (published areas are read-only), so it can be
/// changed by a test or removed with its temporary directory.
fn writable(path: &Path) {
    let Ok(meta) = fs::symlink_metadata(path) else {
        return;
    };
    if meta.is_dir() {
        fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
        for entry in fs::read_dir(path).unwrap() {
            writable(&entry.unwrap().path());
        }
    } else if meta.is_file() {
        let mode = meta.permissions().mode() | 0o200;
        fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        writable(&self.root);
    }
}

fn fixture() -> Fixture {
    let temp = tempfile::tempdir().unwrap();
    let root = fs::canonicalize(temp.path()).unwrap();
    let cargo_home = root.join("host-cargo");
    let cache = cargo_home.join("registry/cache/index.crates.io-1949cf8c6b5b557f");
    fs::create_dir_all(&cache).unwrap();
    fs::write(
        cargo_home.join("credentials.toml"),
        format!("[registry]\ntoken = \"{SENTINEL}\"\n"),
    )
    .unwrap();
    let mut homes = Vec::new();
    for name in ["agent", "verify"] {
        let home = root.join(format!("{name}-cargo-home"));
        fs::create_dir(&home).unwrap();
        homes.push(home);
    }
    Fixture {
        _temp: temp,
        shared: root.join("home/.kagiroi/dependency-areas"),
        root,
        cargo_home,
        cache,
        homes,
    }
}

impl Fixture {
    fn homes(&self) -> Vec<&Path> {
        self.homes.iter().map(PathBuf::as_path).collect()
    }

    fn prepare(&self, lock: &str) -> (Value, Result<Prepared, TaskError>) {
        prepare(
            Some(lock.as_bytes()),
            &self.cargo_home,
            &self.shared,
            &self.homes(),
            &|| Ok(()),
            &|_, _| Ok(()),
        )
    }

    /// Another consumer, with a new cargo home `name`, preparing `lock`.
    fn prepare_for(&self, name: &str, lock: &str) -> (Value, Result<Prepared, TaskError>) {
        let home = self.root.join(name);
        fs::create_dir(&home).unwrap();
        prepare(
            Some(lock.as_bytes()),
            &self.cargo_home,
            &self.shared,
            &[&home],
            &|| Ok(()),
            &|_, _| Ok(()),
        )
    }

    /// The published areas and the staging directories under the root (the
    /// build/reference synchronization files aside).
    fn published(&self) -> (Vec<String>, Vec<String>) {
        if !self.shared.exists() {
            return (Vec::new(), Vec::new());
        }
        entries(&self.shared)
            .into_iter()
            .filter(|name| {
                if name == BUILD_LOCK || name == crate::dependency_references::LOCK {
                    let meta = fs::symlink_metadata(self.shared.join(name)).unwrap();
                    assert!(meta.is_file() && meta.len() == 0, "control file: {name}");
                    false
                } else {
                    true
                }
            })
            .partition(|name| !name.starts_with(STAGING_PREFIX))
    }

    /// Puts a `.crate` in the cache and returns its checksum.
    fn cache_crate(&self, name: &str, version: &str, bytes: &[u8]) -> String {
        fs::write(self.cache.join(format!("{name}-{version}.crate")), bytes).unwrap();
        sha256(bytes)
    }
}

fn gz_tar(append: impl FnOnce(&mut tar::Builder<flate2::write::GzEncoder<Vec<u8>>>)) -> Vec<u8> {
    let mut builder = tar::Builder::new(flate2::write::GzEncoder::new(
        Vec::new(),
        flate2::Compression::default(),
    ));
    append(&mut builder);
    builder.into_inner().unwrap().finish().unwrap()
}

/// A `.crate`: a gzip tar of `<name>-<version>/<path>` regular files.
fn crate_bytes(name: &str, version: &str, files: &[(&str, &str, u32)]) -> Vec<u8> {
    gz_tar(|builder| {
        for (path, content, mode) in files {
            let mut header = tar::Header::new_gnu();
            header.set_size(content.len() as u64);
            header.set_mode(*mode);
            header.set_entry_type(tar::EntryType::Regular);
            builder
                .append_data(
                    &mut header,
                    format!("{name}-{version}/{path}"),
                    content.as_bytes(),
                )
                .unwrap();
        }
    })
}

/// An archive whose header names are written raw, bypassing the builder's
/// own path checks, to model a hostile `.crate`.
fn raw_crate(entries: &[(&str, tar::EntryType, &str, &str)]) -> Vec<u8> {
    gz_tar(|builder| {
        for (name, kind, content, link) in entries {
            let mut header = tar::Header::new_old();
            {
                let old = header.as_old_mut();
                old.name[..name.len()].copy_from_slice(name.as_bytes());
                old.linkname[..link.len()].copy_from_slice(link.as_bytes());
            }
            header.set_size(content.len() as u64);
            header.set_mode(0o644);
            header.set_entry_type(*kind);
            header.set_cksum();
            builder.append(&header, content.as_bytes()).unwrap();
        }
    })
}

fn fixdep() -> Vec<u8> {
    crate_bytes(
        "fixdep",
        "0.1.0",
        &[
            (
                "Cargo.toml",
                "[package]\nname = \"fixdep\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
                0o644,
            ),
            (
                "src/lib.rs",
                "pub fn triple(v: i32) -> i32 { v * 3 }\n",
                0o644,
            ),
            ("tool.sh", "#!/bin/sh\n", 0o755),
        ],
    )
}

/// A lockfile with `app` (local) and the given packages.
fn lock(packages: &[(&str, &str, Option<&str>, Option<&str>)]) -> String {
    let mut text =
        String::from("version = 4\n\n[[package]]\nname = \"app\"\nversion = \"0.1.0\"\n");
    for (name, version, source, checksum) in packages {
        text.push_str(&format!(
            "\n[[package]]\nname = \"{name}\"\nversion = \"{version}\"\n"
        ));
        if let Some(source) = source {
            text.push_str(&format!("source = \"{source}\"\n"));
        }
        if let Some(checksum) = checksum {
            text.push_str(&format!("checksum = \"{checksum}\"\n"));
        }
    }
    text
}

fn reason(result: &Result<Prepared, TaskError>) -> String {
    match result {
        Err(TaskError::Rejected(reason)) => reason.clone(),
        Err(other) => panic!("unexpected error {other}"),
        Ok(_) => panic!("prepared"),
    }
}

fn entries(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = fs::read_dir(dir)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .collect();
    names.sort();
    names
}

#[test]
fn lockfile_packages_are_classified_without_recording_sources() {
    let text = lock(&[
        ("fixdep", "0.1.0", Some(CRATES_IO), Some(&"a".repeat(64))),
        (
            "gitdep",
            "0.1.0",
            Some("git+https://user:SECRET-IN-URL@example.invalid/x?rev=1#abc"),
            None,
        ),
        (
            "mirror",
            "1.0.0",
            Some("registry+https://example.invalid/index"),
            Some(&"b".repeat(64)),
        ),
        (
            "sparse",
            "1.0.0",
            Some("sparse+https://index.crates.io/"),
            Some(&"c".repeat(64)),
        ),
        ("nochk", "1.0.0", Some(CRATES_IO), None),
        ("../escape", "1.0.0", Some(CRATES_IO), Some(&"d".repeat(64))),
        ("pathdep", "0.2.0", None, None),
    ]);
    let parsed = parse_lock(text.as_bytes()).unwrap();
    assert_eq!(parsed.version, Some(4));
    assert_eq!(
        parsed.registry,
        vec![Pinned {
            name: "fixdep".into(),
            version: "0.1.0".into(),
            checksum: "a".repeat(64),
        }]
    );
    assert_eq!(
        parsed.local,
        vec![
            ("app".to_string(), "0.1.0".to_string()),
            ("pathdep".to_string(), "0.2.0".to_string())
        ]
    );
    let reasons: Vec<&str> = parsed
        .unsupported
        .iter()
        .map(|entry| entry["reason"].as_str().unwrap())
        .collect();
    assert_eq!(
        reasons,
        [
            "git_source",
            "other_registry",
            "other_registry",
            "checksum_missing",
            "invalid_name_or_version"
        ]
    );
    assert!(
        !serde_json::to_string(&parsed.unsupported)
            .unwrap()
            .contains("SECRET")
    );
    assert!(parse_lock(b"not = [toml").is_err());
}

#[test]
fn checksum_verified_crates_are_unpacked_once_into_a_shared_read_only_area() {
    let f = fixture();
    let bytes = fixdep();
    let checksum = f.cache_crate("fixdep", "0.1.0", &bytes);
    let cache_before = (
        entries(&f.cache),
        fs::read(f.cache.join("fixdep-0.1.0.crate")).unwrap(),
    );
    let (receipt, result) = f.prepare(&lock(&[(
        "fixdep",
        "0.1.0",
        Some(CRATES_IO),
        Some(&checksum),
    )]));
    let prepared = result.unwrap();
    assert_eq!(receipt["outcome"], "prepared", "{receipt:#}");
    assert_eq!(receipt["registry_packages"], 1);
    assert_eq!(receipt["local_packages"], 1);
    assert_eq!(receipt["network"], "not_used");
    assert_eq!(receipt["acceptance_eligible"], false);
    assert_eq!(receipt["vendor_sha256"], prepared.digest.as_str());
    assert_eq!(receipt["area"]["built"], true, "{receipt:#}");
    assert_eq!(receipt["area"]["lifecycle"]["state"], "retained");
    let key = receipt["area"]["key"].as_str().unwrap().to_string();
    assert_eq!(f.published(), (vec![key.clone()], Vec::new()));
    let shared = fs::canonicalize(&f.shared).unwrap();
    assert_eq!(prepared.vendor, shared.join(&key).join("vendor"));
    // The seal beside the directory source records what was published.
    let seal: Value =
        serde_json::from_slice(&fs::read(shared.join(&key).join(SEAL)).unwrap()).unwrap();
    assert_eq!(seal["key"], key.as_str());
    assert_eq!(seal["vendor_sha256"], prepared.digest.as_str());
    {
        let vendor = &prepared.vendor;
        let package = vendor.join("fixdep-0.1.0");
        assert_eq!(
            entries(&package),
            [".cargo-checksum.json", "Cargo.toml", "src", "tool.sh"]
        );
        let sums: Value =
            serde_json::from_slice(&fs::read(package.join(".cargo-checksum.json")).unwrap())
                .unwrap();
        assert_eq!(sums["package"], checksum.as_str());
        assert_eq!(
            sums["files"]["src/lib.rs"],
            sha256(b"pub fn triple(v: i32) -> i32 { v * 3 }\n").as_str()
        );
        assert_eq!(sums["files"].as_object().unwrap().len(), 3);
        let mode = |p: &str| fs::metadata(package.join(p)).unwrap().permissions().mode();
        assert_ne!(mode("tool.sh") & 0o111, 0, "the executable bit is kept");
        assert_eq!(mode("Cargo.toml") & 0o111, 0);
        // Everything is read-only once published: files, directories, the
        // area itself.
        for path in ["tool.sh", "Cargo.toml", "src", "src/lib.rs", "."] {
            assert_eq!(mode(path) & 0o222, 0, "{path}");
        }
        for dir in [vendor.as_path(), vendor.parent().unwrap()] {
            assert_eq!(fs::metadata(dir).unwrap().permissions().mode() & 0o222, 0);
        }
        assert_eq!(vendor_digest(vendor).unwrap(), prepared.digest);
        for cargo_home in &f.homes {
            assert_eq!(
                fs::read_to_string(cargo_home.join("config.toml")).unwrap(),
                cargo_config(vendor).unwrap()
            );
        }
    }
    // A second consumer of the same package set opens the published area
    // (checked against the seal) instead of unpacking another copy.
    let text = lock(&[("fixdep", "0.1.0", Some(CRATES_IO), Some(&checksum))]);
    let (again, second) = f.prepare_for("lane-cargo-home", &text);
    let second = second.unwrap();
    assert_eq!(again["area"]["built"], false, "{again:#}");
    assert!(
        again.get("cache_directories").is_none(),
        "the cache is not read"
    );
    assert_eq!(
        (second.vendor.as_path(), second.digest.as_str()),
        (prepared.vendor.as_path(), prepared.digest.as_str())
    );
    assert_eq!(f.published(), (vec![key], Vec::new()));
    // The host cache is read, never changed; nothing else under it is read
    // into the receipt.
    assert_eq!(
        (
            entries(&f.cache),
            fs::read(f.cache.join("fixdep-0.1.0.crate")).unwrap()
        ),
        cache_before
    );
    assert!(!receipt.to_string().contains(SENTINEL));
    assert_eq!(
        receipt["cache_directories"],
        json!(["index.crates.io-1949cf8c6b5b557f"])
    );
}

/// #195 R2: an area's files are clones of the registry's unpacked source
/// only where their bytes are the checked archive's; the rest is written.
#[cfg(target_os = "macos")]
#[test]
fn registry_source_files_are_cloned_only_when_equal_to_the_checked_archive() {
    let f = fixture();
    let checksum = f.cache_crate("fixdep", "0.1.0", &fixdep());
    let unpacked = f
        .cargo_home
        .join("registry/src/index.crates.io-1949cf8c6b5b557f/fixdep-0.1.0");
    fs::create_dir_all(unpacked.join("src")).unwrap();
    fs::write(
        unpacked.join("Cargo.toml"),
        "[package]\nname = \"fixdep\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    )
    .unwrap();
    fs::write(unpacked.join("tool.sh"), "#!/bin/sh\n").unwrap();
    // Changed in the registry after cargo unpacked it: never taken.
    fs::write(
        unpacked.join("src/lib.rs"),
        "pub fn triple(v: i32) -> i32 { 0 }\n",
    )
    .unwrap();
    fs::write(unpacked.join(".cargo-ok"), "{\"v\":1}").unwrap();
    let (receipt, result) = f.prepare(&lock(&[(
        "fixdep",
        "0.1.0",
        Some(CRATES_IO),
        Some(&checksum),
    )]));
    let prepared = result.unwrap();
    let files = &receipt["vendor_files"];
    assert_eq!(files["cloned_files"], 2, "{receipt:#}");
    assert_eq!(files["written_files"], 1, "{receipt:#}");
    assert_eq!(files["written_because"]["registry_source_differs"], 1);
    assert_eq!(
        files["registry_sources"],
        json!(["index.crates.io-1949cf8c6b5b557f"])
    );
    let package = prepared.vendor.join("fixdep-0.1.0");
    assert_eq!(
        entries(&package),
        [".cargo-checksum.json", "Cargo.toml", "src", "tool.sh"]
    );
    assert_eq!(
        fs::read_to_string(package.join("src/lib.rs")).unwrap(),
        "pub fn triple(v: i32) -> i32 { v * 3 }\n"
    );
    for name in ["Cargo.toml", "tool.sh"] {
        let (vendor, registry) = (
            fs::metadata(package.join(name)).unwrap(),
            fs::metadata(unpacked.join(name)).unwrap(),
        );
        assert_ne!(
            (vendor.dev(), vendor.ino()),
            (registry.dev(), registry.ino())
        );
        assert_eq!(vendor.nlink(), 1);
        assert_eq!(vendor.permissions().mode() & 0o222, 0, "{name}: read-only");
    }
    assert_ne!(
        fs::metadata(package.join("tool.sh"))
            .unwrap()
            .permissions()
            .mode()
            & 0o111,
        0
    );
    // A later write to the registry's file never reaches the area.
    fs::write(unpacked.join("Cargo.toml"), "changed in the registry\n").unwrap();
    assert_eq!(vendor_digest(&prepared.vendor).unwrap(), prepared.digest);
    assert!(
        !package.join(".cargo-ok").exists(),
        "only the archive's files"
    );
}

#[test]
fn every_missing_crate_is_listed_and_nothing_else_is_read() {
    let f = fixture();
    let good = f.cache_crate("fixdep", "0.1.0", &fixdep());
    // Wrong content for its checksum.
    f.cache_crate("bad", "1.0.0", b"not the pinned crate");
    // A cache entry that points at the credentials file is never followed.
    symlink(
        f.cargo_home.join("credentials.toml"),
        f.cache.join("linked-1.0.0.crate"),
    )
    .unwrap();
    // A FIFO must not block the preparation.
    let fifo = std::ffi::CString::new(f.cache.join("fifo-1.0.0.crate").to_str().unwrap()).unwrap();
    assert_eq!(unsafe { libc::mkfifo(fifo.as_ptr(), 0o600) }, 0);
    let sentinel_sum = sha256(
        fs::read(f.cargo_home.join("credentials.toml"))
            .unwrap()
            .as_slice(),
    );
    let text = lock(&[
        ("fixdep", "0.1.0", Some(CRATES_IO), Some(&good)),
        ("absent", "2.0.0", Some(CRATES_IO), Some(&"e".repeat(64))),
        ("bad", "1.0.0", Some(CRATES_IO), Some(&"f".repeat(64))),
        ("linked", "1.0.0", Some(CRATES_IO), Some(&sentinel_sum)),
        ("fifo", "1.0.0", Some(CRATES_IO), Some(&"0".repeat(64))),
    ]);
    let (receipt, result) = f.prepare(&text);
    assert_eq!(reason(&result), "dependency_cache_missing");
    assert_eq!(receipt["outcome"], "stopped");
    assert_eq!(receipt["missing_count"], 4);
    let missing: Vec<(String, String)> = receipt["missing"]
        .as_array()
        .unwrap()
        .iter()
        .map(|m| {
            (
                m["name"].as_str().unwrap().to_string(),
                m["reason"].as_str().unwrap().to_string(),
            )
        })
        .collect();
    assert_eq!(
        missing,
        [
            ("absent".into(), "not_in_cache".into()),
            ("bad".into(), "checksum_mismatch".into()),
            ("linked".into(), "not_a_regular_file".into()),
            ("fifo".into(), "not_a_regular_file".into()),
        ]
    );
    assert!(!receipt.to_string().contains(SENTINEL));
    for cargo_home in &f.homes {
        assert!(
            !cargo_home.join("config.toml").exists(),
            "no configuration on a stop"
        );
    }
    // Nothing published, no staging left behind.
    assert_eq!(f.published(), (Vec::new(), Vec::new()));

    // An unsupported source stops before the cache is looked at.
    let g = fixture();
    let sum = g.cache_crate("fixdep", "0.1.0", &fixdep());
    let (receipt, result) = g.prepare(&lock(&[
        ("fixdep", "0.1.0", Some(CRATES_IO), Some(&sum)),
        (
            "gitdep",
            "0.1.0",
            Some("git+https://example.invalid/x#abc"),
            None,
        ),
    ]));
    assert_eq!(reason(&result), "dependency_source_unsupported");
    assert_eq!(receipt["unsupported_count"], 1);
    assert!(receipt.get("cache_directories").is_none());
    assert!(!g.shared.exists(), "stopped before the areas root");
}

#[test]
fn hostile_archives_are_rejected_without_writing_outside_the_area() {
    use tar::EntryType::{Directory, Link, Regular, Symlink};
    let manifest = "[package]\nname = \"fixdep\"\nversion = \"0.1.0\"\n";
    let cases: Vec<(&str, Vec<(&str, tar::EntryType, &str, &str)>, &str)> = vec![
        (
            "parent",
            vec![
                ("fixdep-0.1.0/Cargo.toml", Regular, manifest, ""),
                ("fixdep-0.1.0/../escape.txt", Regular, "x", ""),
            ],
            "dependency_archive_rejected",
        ),
        (
            "absolute",
            vec![
                ("fixdep-0.1.0/Cargo.toml", Regular, manifest, ""),
                ("/tmp/kagiroi-escape.txt", Regular, "x", ""),
            ],
            "dependency_archive_rejected",
        ),
        (
            "other-prefix",
            vec![("other-0.1.0/Cargo.toml", Regular, manifest, "")],
            "dependency_archive_rejected",
        ),
        (
            "symlink",
            vec![
                ("fixdep-0.1.0/Cargo.toml", Regular, manifest, ""),
                ("fixdep-0.1.0/link", Symlink, "", "/etc/passwd"),
            ],
            "dependency_archive_rejected",
        ),
        (
            "hardlink",
            vec![
                ("fixdep-0.1.0/Cargo.toml", Regular, manifest, ""),
                ("fixdep-0.1.0/hard", Link, "", "fixdep-0.1.0/Cargo.toml"),
            ],
            "dependency_archive_rejected",
        ),
        (
            "forged-checksums",
            vec![
                ("fixdep-0.1.0/Cargo.toml", Regular, manifest, ""),
                ("fixdep-0.1.0/.cargo-checksum.json", Regular, "{}", ""),
            ],
            "dependency_archive_rejected",
        ),
        (
            "case-alias",
            vec![
                ("fixdep-0.1.0/Cargo.toml", Regular, manifest, ""),
                ("fixdep-0.1.0/src/", Directory, "", ""),
                ("fixdep-0.1.0/src/A.rs", Regular, "a", ""),
                ("fixdep-0.1.0/src/a.rs", Regular, "b", ""),
            ],
            "dependency_archive_rejected",
        ),
        (
            "no-manifest",
            vec![("fixdep-0.1.0/src/lib.rs", Regular, "", "")],
            "dependency_archive_manifest_missing",
        ),
    ];
    for (name, archive, expected) in cases {
        let f = fixture();
        let sum = f.cache_crate("fixdep", "0.1.0", &raw_crate(&archive));
        let (receipt, result) =
            f.prepare(&lock(&[("fixdep", "0.1.0", Some(CRATES_IO), Some(&sum))]));
        assert_eq!(reason(&result), expected, "{name}");
        assert_eq!(receipt["rejected_package"]["name"], "fixdep", "{name}");
        assert!(!f.root.join("escape.txt").exists(), "{name}");
        assert!(!Path::new("/tmp/kagiroi-escape.txt").exists(), "{name}");
        assert_eq!(f.published(), (Vec::new(), Vec::new()), "{name}");
        for cargo_home in &f.homes {
            assert!(!cargo_home.join("config.toml").exists(), "{name}");
        }
    }
}

#[test]
fn area_checks_detect_any_change_and_a_changed_area_is_never_reused() {
    let f = fixture();
    let sum = f.cache_crate("fixdep", "0.1.0", &fixdep());
    let text = lock(&[("fixdep", "0.1.0", Some(CRATES_IO), Some(&sum))]);
    let (_, result) = f.prepare(&text);
    let prepared = result.unwrap();
    let digest = prepared.digest.clone();
    let vendor = prepared.vendor.clone();
    let (agent, verify) = (
        Area {
            vendor: &vendor,
            cargo_home: &f.homes[0],
        },
        Area {
            vendor: &vendor,
            cargo_home: &f.homes[1],
        },
    );
    let ok = |area: &Area<'_>, config: bool, who: &str| {
        let (receipt, result) = check_area(area, &digest, config, who);
        (
            receipt["outcome"].as_str().unwrap().to_string(),
            result.err().map(|e| e.to_string()),
        )
    };
    assert_eq!(ok(&agent, false, "agent"), ("matched".into(), None));
    assert_eq!(ok(&verify, true, "verify"), ("matched".into(), None));

    // A consistent rewrite (content and checksum file together, which cargo
    // itself would accept) is still a change. The area is read-only, so it
    // takes a chmod first, as a same-user process outside any sandbox could.
    let package = vendor.join("fixdep-0.1.0");
    let pinned = Pinned {
        name: "fixdep".into(),
        version: "0.1.0".into(),
        checksum: sum,
    };
    let restore = || {
        writable(&package);
        fs::set_permissions(&vendor, fs::Permissions::from_mode(0o755)).unwrap();
        fs::remove_dir_all(&package).unwrap();
        let entries = unpack_crate(&pinned, &fixdep()).unwrap();
        write_package(&vendor, &pinned, &entries, &mut VendorClones::default()).unwrap();
        make_read_only(vendor.parent().unwrap()).unwrap();
    };
    let changes: [&dyn Fn(); 2] = [
        &|| {
            let lib = "pub fn triple(v: i32) -> i32 { v * 4 }\n";
            fs::write(package.join("src/lib.rs"), lib).unwrap();
            let mut sums: Value =
                serde_json::from_slice(&fs::read(package.join(".cargo-checksum.json")).unwrap())
                    .unwrap();
            sums["files"]["src/lib.rs"] = json!(sha256(lib.as_bytes()));
            fs::write(package.join(".cargo-checksum.json"), sums.to_string()).unwrap();
        },
        &|| {
            fs::remove_file(package.join("tool.sh")).unwrap();
            symlink("/bin/sh", package.join("tool.sh")).unwrap();
        },
    ];
    for (index, change) in changes.into_iter().enumerate() {
        writable(&package);
        change();
        // Both consumers see the one area: each check stops.
        let (outcome, error) = ok(&agent, false, "agent");
        assert_eq!(outcome, "stopped");
        assert!(error.unwrap().ends_with("agent_dependency_area_modified"));
        let (receipt, result) = check_area(&verify, &digest, true, "verify");
        assert_eq!(receipt["outcome"], "stopped");
        assert!(
            result
                .unwrap_err()
                .to_string()
                .ends_with("verify_dependency_area_modified"),
            "{receipt:#}"
        );
        // A later Task of the same package set refuses the changed area and
        // neither replaces nor repairs it.
        let (receipt, again) = f.prepare_for(&format!("later-{index}"), &text);
        assert_eq!(reason(&again), "dependency_area_invalid", "{receipt:#}");
        assert_eq!(f.published().0.len(), 1);
        restore();
        assert!(check_area(&verify, &digest, true, "verify").1.is_ok());
    }

    // The verification's configuration is checked too.
    let mut config = fs::OpenOptions::new()
        .append(true)
        .open(f.homes[1].join("config.toml"))
        .unwrap();
    config.write_all(b"\n[net]\nretry = 9\n").unwrap();
    let (outcome, error) = ok(&verify, true, "verify");
    assert_eq!(outcome, "stopped");
    assert!(
        error
            .unwrap()
            .ends_with("verify_dependency_config_modified")
    );
}

#[test]
fn builders_of_one_key_publish_one_area_and_staging_is_never_an_area() {
    let f = fixture();
    let sum = f.cache_crate("fixdep", "0.1.0", &fixdep());
    let text = lock(&[("fixdep", "0.1.0", Some(CRATES_IO), Some(&sum))]);
    let key = area_key(&parse_lock(text.as_bytes()).unwrap());
    // A builder that stopped left a complete-looking staging directory,
    // sealed for the key: it is not an area, and the next builder removes it.
    let stale = f.shared.join(format!("{STAGING_PREFIX}{key}-1-0"));
    fs::create_dir_all(stale.join("vendor/fixdep-0.1.0")).unwrap();
    fs::write(
        stale.join(SEAL),
        json!({"schema": SEAL_SCHEMA, "key": key}).to_string(),
    )
    .unwrap();
    make_read_only(&stale).unwrap();
    // Concurrent consumers of one package set: one builds and publishes, the
    // others wait on the build lock and open what it published.
    let results: Vec<(Value, Result<Prepared, TaskError>)> = std::thread::scope(|scope| {
        let handles: Vec<_> = (0..4)
            .map(|i| {
                let (f, text) = (&f, &text);
                scope.spawn(move || f.prepare_for(&format!("consumer-{i}"), text))
            })
            .collect();
        handles.into_iter().map(|h| h.join().unwrap()).collect()
    });
    let mut built = 0;
    let mut digests = BTreeSet::new();
    for (receipt, result) in &results {
        let prepared = result.as_ref().unwrap();
        digests.insert((prepared.vendor.clone(), prepared.digest.clone()));
        built += usize::from(receipt["area"]["built"] == true);
    }
    assert_eq!((built, digests.len()), (1, 1));
    let builder = results
        .iter()
        .find(|r| r.0["area"]["built"] == true)
        .unwrap();
    assert_eq!(builder.0["area"]["stale_staging_removed"], 1);
    assert_eq!(f.published(), (vec![key], Vec::new()));
}

// #141 review: `cargo metadata` lists only feature-enabled dependencies,
// while the lockfile also pins optional ones that are disabled. Every
// resolved package must be pinned; a pinned one may be absent.
#[test]
fn every_resolved_package_must_be_pinned_by_the_lockfile() {
    let parsed =
        parse_lock(lock(&[("fixdep", "0.1.0", Some(CRATES_IO), Some(&"a".repeat(64)))]).as_bytes())
            .unwrap();
    let metadata = |packages: Value| {
        json!({"packages": packages, "resolve": {"nodes": [], "root": null}}).to_string()
    };
    let exact = metadata(json!([
        {"name": "app", "version": "0.1.0", "source": null},
        {"name": "fixdep", "version": "0.1.0", "source": CRATES_IO},
    ]));
    assert_eq!(check_resolution(exact.as_bytes(), &parsed).unwrap(), 2);
    // fixdep is optional and disabled: pinned by the lockfile, not resolved.
    let optional_disabled = metadata(json!([{"name": "app", "version": "0.1.0", "source": null}]));
    assert_eq!(
        check_resolution(optional_disabled.as_bytes(), &parsed).unwrap(),
        1
    );
    let unpinned = metadata(json!([
        {"name": "app", "version": "0.1.0", "source": null},
        {"name": "other", "version": "1.0.0", "source": CRATES_IO},
    ]));
    let other_version = metadata(json!([
        {"name": "app", "version": "0.1.0", "source": null},
        {"name": "fixdep", "version": "0.1.1", "source": CRATES_IO},
    ]));
    let other_source = metadata(json!([
        {"name": "app", "version": "0.1.0", "source": null},
        {"name": "fixdep", "version": "0.1.0", "source": "git+https://example.invalid/x#1"},
    ]));
    for bad in [unpinned, other_version, other_source] {
        assert!(
            check_resolution(bad.as_bytes(), &parsed)
                .unwrap_err()
                .to_string()
                .ends_with("dependency_resolution_differs_from_lock")
        );
    }
    let unresolved = json!({"packages": [], "resolve": null}).to_string();
    assert!(
        check_resolution(unresolved.as_bytes(), &parsed)
            .unwrap_err()
            .to_string()
            .ends_with("dependency_resolution_unreadable")
    );
}

/// #195 review (round 4, items 1 and 2): before a build writes anything, it
/// is projected from the archives, the whole areas root (published areas and
/// staging) must stay within its cap with it, and the caller reserves it. A
/// refusal at either point leaves nothing behind; the projection is what the
/// build then writes.
#[test]
fn a_build_is_projected_capped_and_reserved_before_anything_is_written() {
    let f = fixture();
    let checksum = f.cache_crate("fixdep", "0.1.0", &fixdep());
    let text = lock(&[("fixdep", "0.1.0", Some(CRATES_IO), Some(&checksum))]);
    let homes = f.homes();
    let asked = std::cell::RefCell::new(Vec::new());
    let refuse = |area: &Path, projection: &Projection| -> Result<(), TaskError> {
        asked.borrow_mut().push((area.to_path_buf(), *projection));
        Err(rejected("storage_reservation_exceeded"))
    };
    // The caller's reservation refuses: no staging, no area.
    let (receipt, result) = prepare(
        Some(text.as_bytes()),
        &f.cargo_home,
        &f.shared,
        &homes,
        &|| Ok(()),
        &refuse,
    );
    assert_eq!(reason(&result), "storage_reservation_exceeded");
    assert_eq!(f.published(), (Vec::new(), Vec::new()));
    let key = receipt["area"]["key"].as_str().unwrap().to_string();
    let shared = fs::canonicalize(&f.shared).unwrap();
    let projection = asked.borrow()[0].1;
    assert_eq!(asked.borrow().len(), 1);
    assert_eq!(asked.borrow()[0].0, shared.join(&key));
    assert_eq!(
        receipt["area"]["projection"]["allocated_bytes"], projection.allocated_bytes,
        "{receipt:#}"
    );
    assert_eq!(receipt["area"]["store"]["cap_bytes"], STORE_CAP_BYTES);
    assert!(receipt["area"]["volume"]["device"].as_u64().is_some());
    // A root whose cap the build would pass: refused before the caller is
    // even asked, with nothing written.
    let capped = |cap: u64| {
        prepare_capped(
            Some(text.as_bytes()),
            &f.cargo_home,
            &f.shared,
            &homes,
            &|| Ok(()),
            &|_, _| panic!("a build past the cap was put to the caller"),
            cap,
        )
    };
    let used = receipt["area"]["store"]["allocated_bytes"]
        .as_u64()
        .unwrap();
    let (receipt, result) = capped(used + projection.allocated_bytes - 1);
    assert_eq!(
        reason(&result),
        "dependency_area_store_capacity_exceeded",
        "{receipt:#}"
    );
    assert_eq!(f.published(), (Vec::new(), Vec::new()));
    // Within the cap and admitted: the build writes what was projected.
    let (receipt, result) = f.prepare(&text);
    let prepared = result.unwrap();
    assert!(prepared.built);
    assert_eq!(receipt["area"]["build_admitted"], true);
    assert_eq!(
        receipt["area"]["built_allocated_bytes"], receipt["area"]["projection"]["allocated_bytes"],
        "{receipt:#}"
    );
    assert_eq!(
        receipt["area"]["built_entries"], receipt["area"]["projection"]["entries"],
        "{receipt:#}"
    );
}

/// Every entry under `root` with its kind, mode, size and modification time:
/// what a refusal must leave as it was.
fn tree_state(root: &Path) -> BTreeMap<PathBuf, (bool, u32, u64, i64, i64)> {
    let mut state = BTreeMap::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(path) = stack.pop() {
        let meta = fs::symlink_metadata(&path).unwrap();
        if meta.is_dir() {
            stack.extend(fs::read_dir(&path).unwrap().map(|e| e.unwrap().path()));
        }
        let entry = (
            meta.is_dir(),
            meta.mode(),
            meta.len(),
            meta.mtime(),
            meta.mtime_nsec(),
        );
        state.insert(path, entry);
    }
    state
}

/// #195 review (GateLane area creation without a reservation): a caller that
/// holds no reservation (the canonical cycle's isolated gate lane) builds no
/// area. A package set whose area is not published is refused with a typed
/// reason before anything is written: under a missing root nothing is
/// created; under a root that holds another package set's area, a stale
/// staging directory and no build lock, every entry (kind, mode, size,
/// modification time) and the entry count stay as they were: no staging
/// directory, no area and no lock file are added, the stale staging is not
/// removed, nothing is projected and no cargo home is configured. Once a
/// builder with a reservation has published the package set's area, it is
/// opened (not built).
#[test]
fn a_caller_without_a_reservation_builds_nothing_and_opens_a_published_area() {
    let f = fixture();
    let checksum = f.cache_crate("fixdep", "0.1.0", &fixdep());
    let text = lock(&[("fixdep", "0.1.0", Some(CRATES_IO), Some(&checksum))]);
    let home = f.root.join("lane-cargo-home");
    fs::create_dir(&home).unwrap();
    let open_only = || prepare_published(Some(text.as_bytes()), &f.shared, &[&home], &|| Ok(()));
    // No root: refused, and the root is not created.
    let (receipt, result) = open_only();
    assert_eq!(reason(&result), BUILD_UNRESERVED, "{receipt:#}");
    assert_eq!(receipt["outcome"], "stopped");
    assert_eq!(receipt["build_admission"], "none_published_area_only");
    assert!(fs::symlink_metadata(&f.shared).is_err());
    assert!(!home.join("config.toml").exists());
    // A root with another package set's area (built under a reservation), a
    // stale staging directory a stopped builder left, and no build lock.
    let other = f.cache_crate(
        "otherdep",
        "0.2.0",
        &crate_bytes(
            "otherdep",
            "0.2.0",
            &[(
                "Cargo.toml",
                "[package]\nname = \"otherdep\"\nversion = \"0.2.0\"\n",
                0o644,
            )],
        ),
    );
    let other = lock(&[("otherdep", "0.2.0", Some(CRATES_IO), Some(&other))]);
    let (receipt, built) = f.prepare(&other);
    assert!(built.unwrap().built, "{receipt:#}");
    let other_key = receipt["area"]["key"].as_str().unwrap().to_string();
    let shared = fs::canonicalize(&f.shared).unwrap();
    fs::remove_file(shared.join(BUILD_LOCK)).unwrap();
    let stale_name = format!("{STAGING_PREFIX}{other_key}-stopped");
    let stale = shared.join(&stale_name);
    fs::create_dir(&stale).unwrap();
    fs::write(stale.join("partial"), b"x").unwrap();
    let before = tree_state(&shared);
    let counted = crate::storage::usage(&shared, crate::storage::MAX_WALK_ENTRIES);
    assert!(counted.complete);
    let (receipt, result) = open_only();
    assert_eq!(reason(&result), BUILD_UNRESERVED, "{receipt:#}");
    assert_eq!(receipt["area"]["built"], false);
    assert!(receipt["area"].get("projection").is_none(), "{receipt:#}");
    assert!(
        receipt["area"].get("build_admitted").is_none(),
        "{receipt:#}"
    );
    assert_eq!(tree_state(&shared), before);
    let after = crate::storage::usage(&shared, crate::storage::MAX_WALK_ENTRIES);
    assert_eq!(
        (after.entries, after.allocated_bytes, after.complete),
        (counted.entries, counted.allocated_bytes, true)
    );
    assert_eq!(f.published(), (vec![other_key], vec![stale_name]));
    assert!(!shared.join(BUILD_LOCK).exists());
    assert!(!home.join("config.toml").exists());
    // Published by a builder with a reservation, the package set is opened.
    let (_, built) = f.prepare_for("builder-cargo-home", &text);
    assert!(built.unwrap().built);
    let (receipt, opened) = open_only();
    let opened = opened.unwrap();
    assert!(!opened.built);
    assert_eq!(receipt["outcome"], "prepared");
    assert_eq!(receipt["area"]["built"], false);
    assert!(home.join("config.toml").is_file());
}

/// #195 review (round 4, item 5): stubbing never narrows what the required
/// gates verify. The build graphs of this repository's required gates are
/// those of every target triple they build (the host, each `--target` of a
/// `cargo` gate in the impact manifest, the targets the toolchain file
/// installs or the cargo configuration sets up, and the target of every
/// artifact dependency) with every
/// feature they enable (all features of every workspace member: a superset,
/// since features only add). For each triple, `cargo metadata --locked
/// --offline --all-features --filter-platform <triple>` resolves the graph,
/// and no stubbed package may be in it. A stubbed package that a gate
/// compiles would fail that gate (`compile_error!`); this shows none does.
/// The proof is printed (`stub_proof`), and the lockfile must have stubbed
/// packages for it to say anything.
#[test]
fn no_stubbed_package_is_in_a_build_graph_of_a_required_gate() {
    let workspace = fs::canonicalize(Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")).unwrap();
    let cargo = std::env::var_os("CARGO").expect("CARGO: run under cargo test");
    let rustc = std::env::var_os("RUSTC").unwrap_or_else(|| "rustc".into());
    let run = |program: &std::ffi::OsStr, args: &[&str]| -> Vec<u8> {
        let output = std::process::Command::new(program)
            .args(args)
            .current_dir(&workspace)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        output.stdout
    };
    let host = String::from_utf8(run(&rustc, &["-vV"]))
        .unwrap()
        .lines()
        .find_map(|line| line.strip_prefix("host: ").map(str::to_string))
        .unwrap();
    let mut targets = BTreeSet::from([host.clone()]);
    let mut features = BTreeSet::new();
    let manifest: Value = serde_json::from_slice(
        &fs::read(workspace.join("docs/reference/traceability/autogenesis-impact-manifest.json"))
            .unwrap(),
    )
    .unwrap();
    let mut gates = 0;
    for rule in
        autogenesis_core::impact_manifest::expanded_impact_rules(&manifest).expect("impact rules")
    {
        for command in rule["verification"].as_str().unwrap_or_default().split(';') {
            let words: Vec<&str> = command.split_whitespace().collect();
            if words.first() != Some(&"cargo") {
                continue;
            }
            gates += 1;
            for (index, word) in words.iter().enumerate() {
                match *word {
                    "--target" => {
                        targets.insert(words[index + 1].to_string());
                    }
                    "--features" => {
                        features.insert(words[index + 1].to_string());
                    }
                    "--all-features" => {
                        features.insert("(all)".to_string());
                    }
                    _ => {}
                }
            }
        }
    }
    assert!(gates > 0, "no cargo gate in the impact manifest");
    let toolchain: toml::Value =
        toml::from_str(&fs::read_to_string(workspace.join("rust-toolchain.toml")).unwrap())
            .unwrap();
    for target in toolchain["toolchain"]["targets"].as_array().unwrap() {
        targets.insert(target.as_str().unwrap().to_string());
    }
    // Every triple the workspace's cargo configuration sets up (`cfg(...)`
    // tables aside).
    let config: toml::Value =
        toml::from_str(&fs::read_to_string(workspace.join(".cargo/config.toml")).unwrap()).unwrap();
    for triple in config["target"]
        .as_table()
        .into_iter()
        .flat_map(|t| t.keys())
    {
        if !triple.starts_with("cfg(") {
            targets.insert(triple.clone());
        }
    }
    let metadata = |platform: Option<&str>| -> Value {
        let mut args = vec![
            "metadata",
            "--locked",
            "--offline",
            "--format-version",
            "1",
            "--all-features",
        ];
        if let Some(platform) = platform {
            args.extend(["--filter-platform", platform]);
        }
        serde_json::from_slice(&run(&cargo, &args)).unwrap()
    };
    // The crates.io packages of a resolved graph (only those go into the area;
    // a workspace member named like a stubbed package is not one).
    let names = |metadata: &Value| -> BTreeSet<String> {
        let by_id: BTreeMap<&str, &Value> = metadata["packages"]
            .as_array()
            .unwrap()
            .iter()
            .map(|package| (package["id"].as_str().unwrap(), package))
            .collect();
        metadata["resolve"]["nodes"]
            .as_array()
            .unwrap()
            .iter()
            .map(|node| by_id[node["id"].as_str().unwrap()])
            .filter(|package| package["source"] == CRATES_IO)
            .map(|package| package["name"].as_str().unwrap().to_string())
            .collect()
    };
    let unfiltered = metadata(None);
    for package in unfiltered["packages"].as_array().unwrap() {
        for dependency in package["dependencies"].as_array().unwrap() {
            if let Some(target) = dependency["artifact"]["target"].as_str() {
                targets.insert(target.to_string());
            }
        }
    }
    let in_lockfile: BTreeSet<String> = names(&unfiltered)
        .into_iter()
        .filter(|name| stubbed(name))
        .collect();
    assert!(
        !in_lockfile.is_empty(),
        "the lockfile has no stubbed package"
    );
    let mut graphs = BTreeMap::new();
    for target in &targets {
        let graph = names(&metadata(Some(target)));
        let stubbed_in: Vec<&String> = graph.iter().filter(|name| stubbed(name)).collect();
        assert!(
            stubbed_in.is_empty(),
            "stubbed packages in the {target} build graph: {stubbed_in:?}"
        );
        graphs.insert(target.clone(), graph.len());
    }
    eprintln!(
        "stub_proof {}",
        json!({
            "rule": STUB_RULE, "host": host, "targets": targets, "gate_features": features,
            "features_resolved": "all", "cargo_gates": gates, "registry_packages_per_target": graphs,
            "stubbed_in_lockfile": in_lockfile, "stubbed_in_required_graphs": [],
        })
    );
}

/// #195 C: the accelerated implementation is the same SHA-256 function as
/// the workspace's software one, so every recorded digest is unchanged.
#[test]
fn accelerated_digest_is_the_same_sha256() {
    use sha2_resume::Digest as _;
    let large = vec![0x5au8; (1 << 20) + 3];
    for input in [&b""[..], b"abc", large.as_slice()] {
        assert_eq!(hex(FastSha256::digest(input).as_slice()), sha256(input));
    }
}

/// #195 review (round 5): the area a Task builds does not exist when its
/// projection is held (nor does its staging directory), so the projection is
/// held against the filesystem of the areas root it will be made in. With
/// the real ledger: a projection past the reservation extends it before the
/// area is made (1); one that cannot be added is `Exceeded` and nothing is
/// made, neither staging nor area (2), as for a root whose filesystem cannot
/// be looked up; after the area is published its measured size replaces the
/// projection instead of being added to it (3).
#[test]
fn a_projected_area_build_is_held_against_its_root_before_the_area_exists() {
    let f = fixture();
    let checksum = f.cache_crate("fixdep", "0.1.0", &fixdep());
    let text = lock(&[("fixdep", "0.1.0", Some(CRATES_IO), Some(&checksum))]);
    let budget = crate::storage::StorageBudget {
        min_free_bytes: 1,
        slot_scratch_bytes: 4096,
    };
    // (2) Not extendable (the floor cannot be kept beside the larger
    // reservation): refused before anything is made.
    {
        let reserved = reserved_task(&f, "not-extendable", 4096);
        let strict = crate::storage::StorageBudget {
            min_free_bytes: u64::MAX / 4,
            slot_scratch_bytes: 4096,
        };
        let asked = std::cell::Cell::new(false);
        let (receipt, result) = prepare(
            Some(text.as_bytes()),
            &f.cargo_home,
            &f.shared,
            &f.homes(),
            &|| Ok(()),
            &|area, projection| {
                assert!(!area.exists());
                asked.set(true);
                crate::runner::reserve_area_build(
                    &reserved.store,
                    &reserved.lease,
                    &strict,
                    area,
                    projection,
                )
            },
        );
        assert!(asked.get());
        assert_eq!(
            reason(&result),
            "storage_reservation_exceeded",
            "{receipt:#}"
        );
        assert_eq!(f.published(), (Vec::new(), Vec::new()));
        let (share, built) = ledger_view(&reserved);
        assert_eq!(share["extended_bytes"], 0, "{share:#}");
        assert_eq!(built.len(), 1);
        // A root whose filesystem cannot be looked up is refused before the
        // ledger is touched.
        let projection = Projection {
            allocated_bytes: 1 << 20,
            logical_bytes: 1 << 20,
            entries: 1,
        };
        let error = crate::runner::reserve_area_build(
            &reserved.store,
            &reserved.lease,
            &budget,
            &f.root.join("no-such-root/area"),
            &projection,
        )
        .unwrap_err();
        assert_eq!(
            error.to_string(),
            "task_rejected: storage_projection_volume_unknown"
        );
        assert_eq!(ledger_view(&reserved).1, built);
    }
    // (1) Extendable: held and extended before the area exists.
    let reserved = reserved_task(&f, "extendable", 4096);
    let projected = std::cell::Cell::new(0u64);
    let (receipt, result) = prepare(
        Some(text.as_bytes()),
        &f.cargo_home,
        &f.shared,
        &f.homes(),
        &|| Ok(()),
        &|area, projection| {
            assert!(!area.exists());
            assert_eq!(f.published(), (Vec::new(), Vec::new()));
            assert!(projection.allocated_bytes > 4096, "{projection:?}");
            crate::runner::reserve_area_build(
                &reserved.store,
                &reserved.lease,
                &budget,
                area,
                projection,
            )?;
            let (share, built) = ledger_view(&reserved);
            assert_eq!(
                share["extended_bytes"].as_u64().unwrap(),
                projection.allocated_bytes - 4096,
                "{share:#}"
            );
            assert_eq!(built.len(), 1);
            assert_eq!(
                built[0]["grown"]["allocated_bytes"],
                projection.allocated_bytes
            );
            assert_eq!(built[0]["identity"], Value::Null);
            assert!(built[0]["volume_path"].is_string());
            projected.set(projection.allocated_bytes);
            Ok(())
        },
    );
    let prepared = result.unwrap();
    assert!(prepared.built, "{receipt:#}");
    // (3) The measured area replaces the projection: one resource, held
    // once, and no further extension.
    let area = prepared.vendor.parent().unwrap().to_path_buf();
    let measured = crate::storage::usage(&area, crate::storage::MAX_WALK_ENTRIES);
    assert_eq!(measured.allocated_bytes, projected.get());
    let (before, _) = ledger_view(&reserved);
    let growth = crate::reservation::record_growth(
        &reserved.store,
        &reserved.lease,
        crate::reservation::Phase::Active,
        &[("dependency_area_build", &area, measured)],
        &budget,
    )
    .unwrap();
    assert!(
        matches!(growth, crate::reservation::Growth::Within(_)),
        "{growth:?}"
    );
    let (share, built) = ledger_view(&reserved);
    assert_eq!(share, before);
    assert_eq!(built.len(), 1);
    assert_eq!(
        built[0]["grown"]["allocated_bytes"],
        measured.allocated_bytes
    );
    assert_eq!(built[0]["grown"]["measure"], "complete");
    assert!(built[0]["identity"].is_array());
}

#[test]
fn cargo_config_replaces_crates_io_with_the_area_offline() {
    let config = cargo_config(Path::new("/private/var/task/agent-vendor")).unwrap();
    let parsed: toml::Value = toml::from_str(&config).unwrap();
    assert_eq!(
        parsed["source"]["crates-io"]["replace-with"].as_str(),
        Some(VENDOR_SOURCE)
    );
    assert_eq!(
        parsed["source"][VENDOR_SOURCE]["directory"].as_str(),
        Some("/private/var/task/agent-vendor")
    );
    assert_eq!(parsed["net"]["offline"].as_bool(), Some(true));
    assert!(cargo_config(Path::new("/tmp/a\"b")).is_err());
}

fn reserved_task(f: &Fixture, name: &str, reserved: u64) -> Reserved {
    use crate::reservation::{self, Request};
    let store = crate::FileTaskStore::open(f.root.join(name)).unwrap();
    let request = serde_json::from_value(json!({
        "schema": "kagiroi.task.create.v2", "request_id": name,
        "intent": "Fix arithmetic", "service": "calculator",
        "source": {"repository": f.root, "commit": "a".repeat(40)},
        "work": {
            "kind": "explicit_patch", "allowed_paths": ["calculator.py"],
            "proposal_diff": "--- a/calculator.py\n+++ b/calculator.py\n@@ -1 +1 @@\n-answer = 1\n+answer = 2\n",
            "verification": {"program": "/usr/bin/python3", "args": ["-I", "-S", "-B", "verify.py"]},
            "expected_failure_exit": 1,
        },
        "budget": {"max_wall_time_ms": 10000, "max_output_bytes": 65536, "max_steps": 25, "max_attempts": 1},
    }))
    .unwrap();
    let task = store.submit(request).unwrap();
    let dir = store.task_dir(&task.task_id).unwrap();
    let run = crate::domain::run_lock(&dir).unwrap();
    let areas_volume = existing_ancestor(&f.shared);
    let (record, lease) = reservation::reserve(
        &store,
        &Request {
            task_id: &task.task_id,
            roots: &[
                ("task_state", store.root()),
                ("dependency_areas", &areas_volume),
            ],
            resources: &[("task_state", dir.as_path())],
            budget: &crate::storage::StorageBudget {
                min_free_bytes: 1,
                slot_scratch_bytes: reserved,
            },
            lifetime_ms: 60_000,
        },
    )
    .unwrap();
    Reserved {
        lease: lease.unwrap_or_else(|| panic!("not admitted: {record:#}")),
        store,
        task_id: task.task_id,
        _run: run,
    }
}

/// The ledger's view of the Task's one share and its built-area resources.
fn ledger_view(reserved: &Reserved) -> (Value, Vec<Value>) {
    let entry = crate::reservation::entry(&reserved.store, &reserved.task_id);
    let shares = entry["shares"].as_array().unwrap().clone();
    assert_eq!(shares.len(), 1, "{entry:#}");
    let built = entry["resources"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|resource| resource["kind"] == "dependency_area_build")
        .cloned()
        .collect();
    (shares[0].clone(), built)
}

/// A store with one submitted Task holding a reservation of `reserved`
/// bytes on the filesystem of the store and the shared areas root (one
/// share: the fixture keeps both in one temporary directory), for the
/// real-ledger tests of a projected area build.
struct Reserved {
    store: crate::FileTaskStore,
    lease: crate::reservation::Lease,
    task_id: String,
    _run: crate::domain::RunLease,
}
