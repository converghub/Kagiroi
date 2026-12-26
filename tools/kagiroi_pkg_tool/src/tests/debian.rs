use super::*;
use crate::deb_lists::{make_from_packages_txt, read_list_dir, write_list_dir};

fn gzip(bytes: &[u8]) -> Vec<u8> {
    let mut encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
    encoder.write_all(bytes).unwrap();
    encoder.finish().unwrap()
}

/// `.deb`（ar）を手で組む。中の tar は gzip で縮める。
fn build_deb(package: &str, version: &str, scripts: &[&str], data: &[Member<'_>]) -> Vec<u8> {
    let control =
        format!("Package: {package}\nVersion: {version}\nArchitecture: arm64\nDescription: test\n");
    let mut control_members = vec![file_member("./control", control.as_bytes(), 0o644)];
    for script in scripts {
        control_members.push(Member {
            name: script,
            kind: tar::EntryType::Regular,
            data: b"#!/bin/sh\nexit 0\n",
            link: None,
            mode: 0o755,
        });
    }
    let members: [(&str, Vec<u8>); 3] = [
        ("debian-binary", b"2.0\n".to_vec()),
        ("control.tar.gz", gzip(&raw_tar(&control_members))),
        ("data.tar.gz", gzip(&raw_tar(data))),
    ];
    let mut out = b"!<arch>\n".to_vec();
    for (name, bytes) in members {
        let header = format!(
            "{:<16}{:<12}{:<6}{:<6}{:<8}{:<10}`\n",
            name,
            0,
            0,
            0,
            "100644",
            bytes.len()
        );
        assert_eq!(header.len(), 60);
        out.extend_from_slice(header.as_bytes());
        out.extend_from_slice(&bytes);
        if bytes.len() % 2 == 1 {
            out.push(b'\n');
        }
    }
    out
}

#[test]
fn deb_packages_come_from_a_signed_pinned_list() {
    let fx = Fixture::new();
    let cache = fx.path("deb-cache");
    fs::create_dir_all(&cache).unwrap();
    let chromium_elf = elf_aarch64(b"chromium");
    let data = vec![
        file_member("./usr/lib/chromium/chromium", &chromium_elf, 0o755),
        link_member("./usr/bin/chromium", "/usr/lib/chromium/chromium"),
        file_member("./usr/share/doc/chromium/copyright", b"license", 0o644),
        Member {
            name: "./usr/lib/chromium/chromium-copy",
            kind: tar::EntryType::Link,
            data: b"",
            link: Some("./usr/lib/chromium/chromium"),
            mode: 0o755,
        },
    ];
    let deb = build_deb("chromium", "156.0-1", &["./postinst", "./prerm"], &data);
    fs::write(cache.join("chromium_156.0-1_arm64.deb"), &deb).unwrap();
    let packages_txt = fx.path("rootfs.packages.txt");
    fs::write(
        &packages_txt,
        "release=bookworm\narch=arm64\n\nchromium\t156.0-1\tpool/main/c/chromium/chromium_156.0-1_arm64.deb\n\
         libmissing\t1.0\tpool/main/l/libmissing/libmissing_1.0_arm64.deb\n\n[extra]\nx=y\n",
    )
    .unwrap();
    assert_eq!(
        code(make_from_packages_txt(
            &packages_txt,
            &cache,
            "test-debs",
            &[]
        )),
        "PKG_TOOL_DEB_MISSING"
    );
    let list =
        make_from_packages_txt(&packages_txt, &cache, "test-debs", &["chromium".into()]).unwrap();
    let list_dir = fx.path("test.debs");
    write_list_dir(&list, &list_dir, KeyChoice::Dev).unwrap();
    assert_eq!(read_list_dir(&list_dir, TRUSTED_KEYS).unwrap(), list);

    let body = format!(
        "format = \"kagiroi-package-v1\"\nname = \"chromium\"\nversion = \"156.0-1\"\nkind = \"elf\"\n\
         arch = \"aarch64\"\nruntime = \"linux\"\napply = \"next-launch\"\nlayout = \"fhs\"\n\n\
         [source]\ntype = \"deb\"\nlist = \"{}\"\ndebs = [\"chromium\"]\nexclude = [\"usr/share/doc\"]\n\n\
         [caps]\ndisplay = true\nnet = [\"*:443\"]\n\n[[entry]]\npath = \"usr/bin/chromium\"\ncommand = \"chromium\"\n",
        list.id()
    );
    let m = manifest(&fx.root, "chromium.toml", &body);
    let input = Input::Deb {
        list: list_dir.clone(),
        deb_dir: cache.clone(),
    };
    let packed = pack::pack(&m, &input, &fx.path("chromium.kpkg"), KeyChoice::Dev).unwrap();
    assert!(packed.tree.get("usr/share/doc").is_none());
    assert_eq!(
        packed.tree.get("usr/bin/chromium").unwrap().kind,
        TreeEntryKind::Symlink {
            target: "../lib/chromium/chromium".into()
        }
    );
    assert_eq!(packed.debs[0].scripts, ["postinst", "prerm"]);
    let report = packed.report(&fx.path("chromium.kpkg"));
    assert_eq!(report["notes"]["hardlinks_as_files"], 1);
    assert!(report["notes"]["excluded_entries"].as_u64().unwrap() >= 1);
    pack::read_package(&fx.path("chromium.kpkg"), TRUSTED_KEYS).unwrap();

    // 一覧にある .deb の中身が変わっていたら断る。
    let mut changed = deb.clone();
    let last = changed.len() - 1;
    changed[last] ^= 1;
    let tampered_cache = fx.path("tampered-cache");
    fs::create_dir_all(&tampered_cache).unwrap();
    fs::write(tampered_cache.join("chromium_156.0-1_arm64.deb"), &changed).unwrap();
    let tampered = Input::Deb {
        list: list_dir.clone(),
        deb_dir: tampered_cache,
    };
    assert_eq!(
        code(pack::pack(
            &m,
            &tampered,
            &fx.path("t.kpkg"),
            KeyChoice::Dev
        )),
        "PKG_DIGEST_MISMATCH"
    );
    // 一覧の署名を外すと読めない。説明書きの一覧の ID と違う一覧も断る。
    let unsigned = fx.path("unsigned.debs");
    write_list_dir(&list, &unsigned, KeyChoice::None).unwrap();
    assert_eq!(
        code(read_list_dir(&unsigned, TRUSTED_KEYS)),
        "PKG_SIGNATURE_MISSING"
    );
    let other_list =
        make_from_packages_txt(&packages_txt, &cache, "other-name", &["chromium".into()]).unwrap();
    let other_dir = fx.path("other.debs");
    write_list_dir(&other_list, &other_dir, KeyChoice::Dev).unwrap();
    let mismatch = Input::Deb {
        list: other_dir,
        deb_dir: cache.clone(),
    };
    assert_eq!(
        code(pack::pack(
            &m,
            &mismatch,
            &fx.path("m.kpkg"),
            KeyChoice::Dev
        )),
        "PKG_DIGEST_MISMATCH"
    );
    // deb の出どころを別の入力で作ろうとすると断る。
    assert_eq!(
        code(pack::pack(
            &m,
            &Input::Dir(fx.hello_dir(b"d")),
            &fx.path("x.kpkg"),
            KeyChoice::Dev
        )),
        "PKG_TOOL_DEB_INPUT_MISMATCH"
    );
}

/// 試験用の取得: 決めた URL だけを手元のバイト列で返し、頼まれた URL を覚える。
struct FakeFetch {
    files: std::collections::BTreeMap<String, Vec<u8>>,
    requested: std::cell::RefCell<Vec<String>>,
}

impl crate::debian::Fetcher for FakeFetch {
    fn fetch(
        &self,
        url: &str,
        dest: &Path,
        max_bytes: u64,
        allowed_hosts: &[String],
    ) -> anyhow::Result<()> {
        crate::debian::check_url(url, allowed_hosts)?;
        self.requested.borrow_mut().push(url.to_string());
        let Some(bytes) = self.files.get(url) else {
            anyhow::bail!(crate::error::ToolError::FetchFailed {
                url: url.into(),
                reason: "HTTP 404".into(),
            });
        };
        if bytes.len() as u64 > max_bytes {
            anyhow::bail!(crate::error::ToolError::FetchFailed {
                url: url.into(),
                reason: "大きすぎる".into(),
            });
        }
        fs::write(dest, bytes)?;
        Ok(())
    }
}

/// 試験用の署名の確認: `FAKE-SIGNED <鍵の SHA-256>` で始まる InRelease だけを通す。
struct FakeCheck;

impl crate::debian::ReleaseCheck for FakeCheck {
    fn verify(&self, key: &[u8], inrelease: &Path, _work: &Path) -> anyhow::Result<Vec<u8>> {
        let text = fs::read_to_string(inrelease)?;
        let head = format!("FAKE-SIGNED {}\n", Sha256Digest::of(key).to_hex());
        match text.strip_prefix(&head) {
            Some(body) => Ok(body.as_bytes().to_vec()),
            None => anyhow::bail!(crate::error::ToolError::IndexSignature {
                reason: "試験の署名が無い".into(),
            }),
        }
    }

    fn fingerprint(&self) -> &str {
        "TEST"
    }
}

fn files_under(dir: &Path) -> Vec<String> {
    let mut out = Vec::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(next) = stack.pop() {
        for entry in fs::read_dir(&next).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                stack.push(path.clone());
            }
            out.push(
                path.strip_prefix(dir)
                    .unwrap()
                    .to_string_lossy()
                    .to_string(),
            );
        }
    }
    out.sort();
    out
}

#[test]
fn debian_fetch_connects_only_to_the_plan_and_keeps_only_checked_files() {
    use crate::debian::{
        ARCHIVE_KEY_URL, DebFetchOptions, IndexOptions, fetch_debs, fetch_index, list_from_index,
        read_verified_index,
    };
    let fx = Fixture::new();
    let mirror = "https://mirror.test/debian";
    let key = b"-----BEGIN PGP PUBLIC KEY BLOCK-----\n\nAQID\n=abcd\n-----END PGP PUBLIC KEY BLOCK-----\n".to_vec();
    let debs = [
        (
            "coreutils",
            "9.1-1",
            "libc6 (>= 2.34), libattr1 (>= 1:2.4.48), libacl1 (>= 2.2.23)",
        ),
        ("libattr1", "1:2.5.1-4", "libc6 (>= 2.17)"),
        ("grep", "3.8-5", "libc6 (>= 2.34), libpcre2-8-0 (>= 10.40)"),
    ];
    let mut packages = String::new();
    let mut served = std::collections::BTreeMap::new();
    for (name, version, depends) in debs {
        let bytes = build_deb(
            name,
            version,
            &["./postinst"],
            &[file_member(
                &format!("./usr/bin/{name}"),
                name.as_bytes(),
                0o755,
            )],
        );
        let filename = format!("pool/main/{}/{name}/{name}_{version}_arm64.deb", &name[..1]);
        packages.push_str(&format!(
            "Package: {name}\nVersion: {version}\nArchitecture: arm64\nDepends: {depends}\nFilename: {filename}\nSize: {}\nSHA256: {}\nDescription: x\n continued\n\n",
            bytes.len(),
            Sha256Digest::of(&bytes).to_hex()
        ));
        served.insert(format!("{mirror}/{filename}"), bytes);
    }
    packages.push_str("Package: libpcre2-8-0\nVersion: 10.42-1\nArchitecture: arm64\nFilename: pool/main/p/pcre2/libpcre2-8-0_10.42-1_arm64.deb\nSize: 10\nSHA256: 0000000000000000000000000000000000000000000000000000000000000000\n\n");
    let packages_gz = gzip(packages.as_bytes());
    let packages_sha = Sha256Digest::of(&packages_gz);
    let inrelease = |key: &[u8], gz_sha: &Sha256Digest, gz_len: usize| {
        format!(
            "FAKE-SIGNED {}\nOrigin: Debian\nCodename: bookworm\nDate: Sat, 09 Aug 2025 09:48:47 UTC\nAcquire-By-Hash: yes\nSHA256:\n {} {} main/binary-arm64/Packages.gz\n {} 1 main/binary-amd64/Packages.gz\n",
            Sha256Digest::of(key).to_hex(),
            gz_sha.to_hex(),
            gz_len,
            gz_sha.to_hex()
        )
        .into_bytes()
    };
    let inrelease_url = format!("{mirror}/dists/bookworm/InRelease");
    let by_hash = format!(
        "{mirror}/dists/bookworm/main/binary-arm64/by-hash/SHA256/{}",
        packages_sha.to_hex()
    );
    served.insert(ARCHIVE_KEY_URL.to_string(), key.clone());
    served.insert(
        inrelease_url.clone(),
        inrelease(&key, &packages_sha, packages_gz.len()),
    );
    served.insert(by_hash.clone(), packages_gz.clone());
    let fetch = FakeFetch {
        files: served.clone(),
        requested: Default::default(),
    };
    let options = |out: &str, dry_run: bool| IndexOptions {
        mirror: mirror.into(),
        suite: "bookworm".into(),
        component: "main".into(),
        arch: "arm64".into(),
        out: fx.path(out),
        archive_key: None,
        dry_run,
    };

    // 確認用の動きは何にも接続せず、何も書かない。
    let plan = fetch_index(&options("dl", true), &fetch, &FakeCheck).unwrap();
    assert!(fetch.requested.borrow().is_empty());
    assert!(!fx.path("dl").exists());
    let urls: Vec<&str> = plan["connections"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c["url"].as_str().unwrap())
        .collect();
    assert_eq!(urls[0], ARCHIVE_KEY_URL);
    assert_eq!(urls[1], inrelease_url);
    assert!(urls[2].starts_with(&format!(
        "{mirror}/dists/bookworm/main/binary-arm64/by-hash/SHA256/"
    )));
    assert_eq!(
        plan["source"]["file"],
        "tools/kagiroi_pkg_tool/src/debian.rs"
    );

    // 索引を取りに行く。接続は計画の 3 つだけ。
    fetch_index(&options("dl", false), &fetch, &FakeCheck).unwrap();
    assert_eq!(
        *fetch.requested.borrow(),
        vec![
            ARCHIVE_KEY_URL.to_string(),
            inrelease_url.clone(),
            by_hash.clone()
        ]
    );
    assert_eq!(
        files_under(&fx.path("dl")),
        vec![
            "dists",
            "dists/bookworm",
            "dists/bookworm/InRelease",
            "dists/bookworm/main",
            "dists/bookworm/main/binary-arm64",
            "dists/bookworm/main/binary-arm64/Packages.gz",
            "keys",
            "keys/archive-key-12.asc",
            "record.jsonl",
        ]
    );
    let record = fs::read_to_string(fx.path("dl/record.jsonl")).unwrap();
    assert_eq!(record.lines().count(), 3);
    assert!(record.lines().all(|l| l.contains("\"result\":\"ok\"")));

    // 署名が合わない InRelease、中身の違う Packages.gz は、何も残さない（記録だけ）。
    let mut bad_sig = served.clone();
    bad_sig.insert(inrelease_url.clone(), b"Codename: bookworm\n".to_vec());
    let fetch_bad = FakeFetch {
        files: bad_sig,
        requested: Default::default(),
    };
    assert_eq!(
        code(fetch_index(
            &options("bad-sig", false),
            &fetch_bad,
            &FakeCheck
        )),
        "PKG_TOOL_INDEX_SIGNATURE"
    );
    assert_eq!(files_under(&fx.path("bad-sig")), vec!["record.jsonl"]);
    let mut bad_gz = served.clone();
    bad_gz.insert(by_hash.clone(), gzip(b"Package: evil\n"));
    let fetch_bad = FakeFetch {
        files: bad_gz,
        requested: Default::default(),
    };
    assert_eq!(
        code(fetch_index(
            &options("bad-gz", false),
            &fetch_bad,
            &FakeCheck
        )),
        "PKG_TOOL_FETCH_MISMATCH"
    );
    assert_eq!(files_under(&fx.path("bad-gz")), vec!["record.jsonl"]);
    assert!(
        fs::read_to_string(fx.path("bad-gz/record.jsonl"))
            .unwrap()
            .contains("\"result\":\"failed\"")
    );
    // 期限の過ぎた索引は断る。
    let mut expired = served.clone();
    let mut text = String::from_utf8(inrelease(&key, &packages_sha, packages_gz.len())).unwrap();
    text.push_str("Valid-Until: Thu, 01 Jan 1970 00:00:00 UTC\n");
    expired.insert(inrelease_url.clone(), text.into_bytes());
    let fetch_expired = FakeFetch {
        files: expired,
        requested: Default::default(),
    };
    assert_eq!(
        code(fetch_index(
            &options("expired", false),
            &fetch_expired,
            &FakeCheck
        )),
        "PKG_TOOL_INDEX_FORMAT"
    );

    // 一覧: 頼んだ 3 つだけを入れ、足りない依存は報告に分ける。
    let present = fx.path("rootfs.packages.txt");
    fs::write(
        &present,
        "release=bookworm\narch=arm64\n\nlibc6\t2.36-9+deb12u10\tpool/x.deb\nlibacl1\t2.3.1-3\tpool/y.deb\nlibpcre2-8-0\t10.34-7\tpool/z.deb\n",
    )
    .unwrap();
    let verified = read_verified_index(
        &fx.path("dl"),
        "bookworm",
        "main",
        "arm64",
        None,
        &FakeCheck,
    )
    .unwrap();
    assert_eq!(verified.packages_sha256, packages_sha);
    let only: Vec<String> = ["coreutils", "libattr1", "grep"].map(String::from).to_vec();
    let (list, report) = list_from_index(
        &verified,
        std::slice::from_ref(&present),
        &only,
        "base-utils",
    )
    .unwrap();
    assert_eq!(
        list.debs
            .iter()
            .map(|d| d.package.as_str())
            .collect::<Vec<_>>(),
        vec!["coreutils", "grep", "libattr1"]
    );
    assert_eq!(list.origin, "debian-inrelease");
    assert_eq!(list.index_sha256, Some(packages_sha));
    let missing = report["missing_dependencies"].as_array().unwrap();
    assert_eq!(missing.len(), 1, "{report:#}");
    assert_eq!(missing[0]["needed_by"], "grep");
    assert_eq!(missing[0]["requirement"], "libpcre2-8-0 (>= 10.40)");
    assert_eq!(missing[0]["candidates"][0]["version"], "10.42-1");
    assert!(
        report["dependencies_satisfied"]
            .as_array()
            .unwrap()
            .iter()
            .any(|s| s["by"] == "list:libattr1 1:2.5.1-4")
    );
    assert_eq!(
        code(list_from_index(
            &verified,
            std::slice::from_ref(&present),
            &["nonexistent".into()],
            "x"
        )),
        "PKG_TOOL_DEB_NOT_IN_INDEX"
    );
    let list_dir = fx.path("base-utils.debs");
    use crate::deb_lists::{RESOLVE_FILE, read_resolution, write_resolved_list_dir};
    let mut wrong = report.clone();
    wrong["debs"][0]["size"] = serde_json::json!(0);
    assert_eq!(
        code(write_resolved_list_dir(
            &list,
            &list_dir,
            KeyChoice::Dev,
            &wrong
        )),
        "PKG_TOOL_INDEX_FORMAT"
    );
    assert!(!list_dir.exists());
    write_resolved_list_dir(&list, &list_dir, KeyChoice::Dev, &report).unwrap();
    let list = read_list_dir(&list_dir, TRUSTED_KEYS).unwrap();
    let saved = read_resolution(&list_dir).unwrap().unwrap();
    assert_eq!(saved, report);

    // .deb の確認用の動き。
    let deb_options = |dry_run: bool| DebFetchOptions {
        mirror: mirror.into(),
        out: fx.path("dl"),
        dry_run,
    };
    let fetch = FakeFetch {
        files: served.clone(),
        requested: Default::default(),
    };
    let plan = fetch_debs(&list, Some(&saved), &deb_options(true), &fetch).unwrap();
    assert_eq!(plan["dependency_report_available"], true);
    let path = list_dir.join(RESOLVE_FILE);
    fs::write(&path, b"{").unwrap();
    assert_eq!(code(read_resolution(&list_dir)), "PKG_TOOL_INDEX_FORMAT");
    for invalid in [wrong, serde_json::json!({}), serde_json::Value::Null] {
        fs::write(&path, serde_json::to_vec(&invalid).unwrap()).unwrap();
        let bad = read_resolution(&list_dir).unwrap();
        assert_eq!(
            code(fetch_debs(&list, bad.as_ref(), &deb_options(false), &fetch)),
            "PKG_TOOL_INDEX_FORMAT"
        );
    }
    fs::remove_file(&path).unwrap();
    assert!(read_resolution(&list_dir).unwrap().is_none());
    let legacy = fetch_debs(&list, None, &deb_options(true), &fetch).unwrap();
    assert_eq!(legacy["dependency_report_available"], false);
    fs::create_dir(&path).unwrap();
    assert!(read_resolution(&list_dir).is_err());
    assert!(fetch.requested.borrow().is_empty());
    assert_eq!(plan["connections"].as_array().unwrap().len(), 3);
    assert_eq!(
        plan["not_fetched_missing_dependencies"][0]["needed_by"],
        "grep"
    );
    for connection in plan["connections"].as_array().unwrap() {
        let deb = list
            .debs
            .iter()
            .find(|d| connection["package"] == d.package.as_str())
            .unwrap();
        assert_eq!(connection["expected_size"], deb.size);
        assert_eq!(connection["expected_sha256"], deb.sha256.to_text());
        assert_eq!(connection["url"], format!("{mirror}/{}", deb.filename));
    }

    // grep だけ中身が違う: grep は消し、ほかの 2 つは残す。
    let grep_url = format!("{mirror}/{}", list.get("grep").unwrap().filename);
    let mut tampered = served.clone();
    tampered.insert(
        grep_url.clone(),
        build_deb(
            "grep",
            "3.8-5",
            &[],
            &[file_member("./usr/bin/grep", b"evil", 0o755)],
        ),
    );
    let fetch = FakeFetch {
        files: tampered,
        requested: Default::default(),
    };
    assert_eq!(
        code(fetch_debs(
            &list,
            Some(&report),
            &deb_options(false),
            &fetch
        )),
        "PKG_TOOL_FETCH_FAILED"
    );
    let debs_dir: Vec<String> = files_under(&fx.path("dl/debs"));
    assert_eq!(
        debs_dir,
        vec!["coreutils_9.1-1_arm64.deb", "libattr1_1:2.5.1-4_arm64.deb"]
    );
    assert!(
        !files_under(&fx.path("dl"))
            .iter()
            .any(|p| p.contains(".partial"))
    );
    // 直した中身でもう一度: 置いてある 2 つには接続しない。
    let fetch = FakeFetch {
        files: served.clone(),
        requested: Default::default(),
    };
    let done = fetch_debs(&list, Some(&report), &deb_options(false), &fetch).unwrap();
    assert_eq!(*fetch.requested.borrow(), vec![grep_url.clone()]);
    assert_eq!(done["debs"].as_array().unwrap().len(), 3);
    assert!(
        done["debs"]
            .as_array()
            .unwrap()
            .iter()
            .any(|d| d["maintainer_scripts_not_run"][0] == "postinst")
    );
    let record = fs::read_to_string(fx.path("dl/record.jsonl")).unwrap();
    assert_eq!(
        record
            .lines()
            .filter(|l| l.contains("\"result\":\"failed\""))
            .count(),
        1
    );

    // ほかのミラーのホストを指す一覧は、接続する前に断る（URL は一覧とミラーからだけ作る）。
    let fetch = FakeFetch {
        files: served,
        requested: Default::default(),
    };
    let evil = DebFetchOptions {
        mirror: "http://mirror.test/debian".into(),
        out: fx.path("dl2"),
        dry_run: false,
    };
    assert_eq!(
        code(fetch_debs(&list, None, &evil, &fetch)),
        "PKG_TOOL_FETCH_REFUSED"
    );
    assert!(fetch.requested.borrow().is_empty());
}
