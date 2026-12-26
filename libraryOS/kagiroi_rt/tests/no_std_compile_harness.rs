use std::path::PathBuf;
use std::process::Command;

#[test]
fn ipc_waitset_no_std_compile_pass() {
    let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let harness_manifest = manifest_dir.join("tests/no_std_harness/Cargo.toml");
    let target_dir = manifest_dir.join("target/no_std_harness");
    let cargo = std::env::var("CARGO").unwrap_or_else(|_| "cargo".to_string());

    let output = Command::new(cargo)
        .arg("check")
        .arg("--manifest-path")
        .arg(&harness_manifest)
        .arg("--no-default-features")
        .env("CARGO_TARGET_DIR", &target_dir)
        .output()
        .expect("failed to invoke cargo check for no_std harness");

    assert!(
        output.status.success(),
        "no_std compile harness failed\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}
