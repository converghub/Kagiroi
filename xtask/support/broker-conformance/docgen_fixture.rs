// Minimal, real Cargo-built generator used only in isolated broker fixtures.
// Its mode is an explicit tracked input, never a production broker switch.
use std::path::Path;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    assert_eq!(args.len(), 6);
    assert_eq!(&args[..3], &["docgen", "doc-index", "--out"]);
    assert_eq!(args[4], "--matrix-out");
    let output = Path::new(&args[3]);
    let matrix = Path::new(&args[5]);
    let stage = output.parent().unwrap();
    assert_eq!(stage, matrix.parent().unwrap());
    assert_eq!(output.file_name().unwrap(), "doc-index.generated.yaml");
    assert_eq!(matrix.file_name().unwrap(), "traceability-matrix.md");
    let names = [
        "doc-index.generated.yaml",
        "traceability-matrix.md",
        "interface-governance-matrix.md",
        "release-0.3.0-acceptance-matrix.md",
        "release-0.4.0-acceptance-matrix.md",
    ];
    let mode = std::fs::read_to_string("docgen-mode.txt").unwrap();
    let mut words = mode.split_whitespace();
    let mode = words.next().unwrap_or("");
    if mode == "slow-write-v1" {
        std::thread::sleep(std::time::Duration::from_secs(12));
    }
    if mode == "stale-wait" {
        // `stale-wait <ready> <executions>`: record this one execution and
        // its session outside the repository, then wait to be stopped. A
        // failed fixture cannot leave an unbounded orphan.
        let ready = Path::new(words.next().unwrap());
        let executions = Path::new(words.next().unwrap());
        unsafe extern "C" {
            fn getsid(pid: i32) -> i32;
            fn getpgrp() -> i32;
        }
        let record = format!(
            "{{\"pid\": {}, \"process_group_id\": {}, \"schema\": \"kagiroi.conformance.stale_child.v1\", \"session_id\": {}}}\n",
            std::process::id(),
            unsafe { getpgrp() },
            unsafe { getsid(0) }
        );
        use std::io::Write;
        let mut log = std::fs::OpenOptions::new()
            .append(true)
            .create(true)
            .open(executions)
            .unwrap();
        log.write_all(record.as_bytes()).unwrap();
        log.sync_all().unwrap();
        let temporary = ready.with_extension("write");
        std::fs::write(&temporary, &record).unwrap();
        std::fs::rename(&temporary, ready).unwrap();
        std::thread::sleep(std::time::Duration::from_secs(30));
        return;
    }
    if mode == "unrelated" {
        std::fs::write("seed.txt", b"unexpected protected mutation\n").unwrap();
    }
    std::fs::create_dir_all(stage).unwrap();
    for (index, name) in names.iter().enumerate() {
        if mode == "missing" && index == names.len() - 1 {
            continue;
        }
        if mode == "symlink" && index == names.len() - 1 {
            std::os::unix::fs::symlink(names[0], stage.join(name)).unwrap();
            continue;
        }
        let payload = if mode == "unchanged" {
            std::fs::read(Path::new("docs/reference/traceability").join(name)).unwrap()
        } else if mode == "toolchain-env" {
            // The Rustup toolchain the broker bound the capsule child to.
            let toolchain = std::env::var("RUSTUP_TOOLCHAIN").unwrap_or_default();
            format!("generated-v1 {name} rustup_toolchain={toolchain}\n").into_bytes()
        } else {
            format!("generated-v1 {name}\n").into_bytes()
        };
        std::fs::write(stage.join(name), payload).unwrap();
        if mode == "fail" {
            std::process::exit(19);
        }
    }
    if mode == "extra" {
        std::fs::write(stage.join("unexpected.txt"), b"extra\n").unwrap();
    }
}
