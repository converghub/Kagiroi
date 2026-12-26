//! Exercise relative CLI paths without changing the test runner's working directory.
use std::fs;
use std::io::Read;
use std::process::Command;

#[test]
fn pack_in_working_directory_succeeds_and_refuses_overwrite() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(
        dir.path().join("hello.toml"),
        r#"format = "kagiroi-package-v1"
name = "hello"
version = "1.0"
kind = "elf"
arch = "aarch64"
runtime = "linux"
apply = "next-launch"
layout = "fhs"

[source]
type = "local-dev"
"#,
    )
    .unwrap();
    fs::create_dir_all(dir.path().join("input/usr/share")).unwrap();
    fs::write(dir.path().join("input/usr/share/hello"), "hello").unwrap();
    let run = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_kagiroi-pkg"))
            .current_dir(dir.path())
            .args(args)
            .output()
            .unwrap()
    };
    let pack = [
        "pack",
        "--manifest",
        "hello.toml",
        "--from-dir",
        "input",
        "--out",
        "hello.kpkg",
    ];
    let first = run(&pack);
    assert!(first.status.success(), "{first:?}");
    let verified = run(&["verify-package", "hello.kpkg"]);
    assert!(verified.status.success(), "{verified:?}");
    fs::write(dir.path().join("input/usr/share/hello"), "changed").unwrap();
    let again = run(&pack);
    assert_eq!(again.status.code(), Some(2), "{again:?}");
    assert!(String::from_utf8_lossy(&again.stderr).contains("PKG_TOOL_OUTPUT_EXISTS"));
    let after = run(&["verify-package", "hello.kpkg"]);
    assert!(after.status.success(), "{after:?}");
    assert_eq!(after.stdout, verified.stdout);
}

#[test]
fn example_packs_a_text_file_and_restores_it_after_removal() {
    check_rollback(false);
}

#[test]
fn store_seeded_during_init_restores_its_first_generation() {
    check_rollback(true);
}

fn check_rollback(seed_at_init: bool) {
    let dir = tempfile::tempdir().unwrap();
    let run = |args: &[&str]| {
        let result = Command::new(env!("CARGO_BIN_EXE_kagiroi-pkg"))
            .current_dir(dir.path())
            .args(args)
            .output()
            .unwrap();
        assert!(result.status.success(), "{args:?}: {result:?}");
        serde_json::from_slice::<serde_json::Value>(&result.stdout).unwrap()
    };
    let greeting = include_bytes!("../examples/greeting.txt");
    fs::write(
        dir.path().join("hello.toml"),
        include_str!("../examples/hello.toml"),
    )
    .unwrap();
    fs::write(dir.path().join("greeting.txt"), greeting).unwrap();
    let dest = "usr/share/kagiroi/greeting.txt";
    let packed = run(&[
        "pack",
        "--manifest",
        "hello.toml",
        "--from-file",
        "greeting.txt",
        "--as",
        dest,
        "--key",
        "none",
        "--out",
        "hello.kpkg",
    ]);
    assert_eq!(packed["signed"], false);
    assert_eq!(packed["signer"], "none");
    assert_eq!(packed["files"], 1);
    assert_eq!(packed["id"], run(&["verify-package", "hello.kpkg"])["id"]);
    if seed_at_init {
        run(&["store", "init", "--store", "demo", "--user", "hello.kpkg"]);
    } else {
        run(&["store", "init", "--store", "demo"]);
        assert_eq!(
            run(&["store", "list", "--store", "demo"])["packages"],
            serde_json::json!([])
        );
        let added = run(&["store", "add", "--store", "demo", "hello.kpkg"]);
        assert_eq!(added["added"][0]["name"], "hello-data");
        assert_eq!(added["to"]["number"], 2);
    }
    let list = || run(&["store", "list", "--store", "demo"]);
    let original = list();
    let installed = if seed_at_init { 1 } else { 2 };
    assert_eq!(original["generation"], installed);
    assert_eq!(original["packages"][0]["name"], "hello-data");
    run(&["store", "remove", "--store", "demo", "hello-data"]);
    let empty = list();
    assert_eq!(empty["generation"], installed + 1);
    assert_eq!(empty["packages"], serde_json::json!([]));
    run(&["store", "rollback", "--store", "demo"]);
    assert_eq!(list(), original);
    let history = run(&[
        "store",
        "generations",
        "--store",
        "demo",
        "--profile",
        "user",
    ]);
    let current: Vec<_> = history["generations"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|item| item["current"] == true)
        .collect();
    assert_eq!(current.len(), 1);
    assert_eq!(current[0]["id"], original["id"]);
    assert_eq!(current[0]["number"], installed);
    assert_eq!(run(&["store", "verify", "--store", "demo"])["status"], "ok");
    run(&["store", "root", "--store", "demo", "--out", "root.tar"]);
    let mut tar = tar::Archive::new(fs::File::open(dir.path().join("root.tar")).unwrap());
    let mut entry = tar
        .entries()
        .unwrap()
        .map(Result::unwrap)
        .find(|e| e.path().unwrap().as_ref() == std::path::Path::new(dest))
        .unwrap();
    let mut contents = Vec::new();
    entry.read_to_end(&mut contents).unwrap();
    assert_eq!(contents, greeting);
}
