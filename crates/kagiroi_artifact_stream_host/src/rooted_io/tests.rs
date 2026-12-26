use super::*;
use tempfile::tempdir;

#[test]
fn immutable_publication_never_overwrites_a_concurrent_conflict() {
    let dir = tempdir().unwrap();
    let target = dir.path().join("immutable.bin");
    let rooted = RootedDir::open(dir.path()).unwrap();
    let barrier = std::sync::Arc::new(std::sync::Barrier::new(3));
    let mut handles = Vec::new();
    for byte in [0x11u8, 0x22u8] {
        let target = target.clone();
        let barrier = barrier.clone();
        let rooted = rooted.clone();
        handles.push(std::thread::spawn(move || {
            let bytes = vec![byte; 4096];
            barrier.wait();
            (
                bytes.clone(),
                rooted.persist_immutable_bytes(&target, &bytes, "race"),
            )
        }));
    }
    barrier.wait();
    let results = handles
        .into_iter()
        .map(|handle| handle.join().unwrap())
        .collect::<Vec<_>>();
    assert_eq!(
        results.iter().filter(|(_, result)| result.is_ok()).count(),
        1
    );
    let published = fs::read(&target).unwrap();
    assert!(
        results
            .iter()
            .any(|(candidate, result)| result.is_ok() && candidate == &published)
    );
    assert!(
        results
            .iter()
            .any(|(candidate, result)| result.is_err() && candidate != &published)
    );
}

#[cfg(unix)]
#[test]
fn rooted_reader_rejects_symlinked_parent_components() {
    let dir = tempdir().unwrap();
    let input_root = dir.path().join("input");
    let outside = dir.path().join("outside");
    fs::create_dir_all(&input_root).unwrap();
    fs::create_dir_all(&outside).unwrap();
    let outside_file = outside.join("chunk.klog");
    fs::write(&outside_file, b"outside").unwrap();
    std::os::unix::fs::symlink(&outside, input_root.join("redirect")).unwrap();
    let rooted = RootedDir::open(&input_root).unwrap();
    assert!(
        rooted
            .read_limited(&input_root.join("redirect/chunk.klog"), 4096)
            .expect_err("symlink parent")
            .to_string()
            .contains("ROOTED_ARTIFACT_PARENT_OPEN_FAILED")
    );
}

#[cfg(unix)]
#[test]
fn rooted_output_stays_on_opened_root_fd_after_requested_alias_swap() {
    let dir = tempdir().unwrap();
    let real = dir.path().join("real");
    let outside = dir.path().join("outside");
    let alias = dir.path().join("alias");
    fs::create_dir_all(&real).unwrap();
    fs::create_dir_all(&outside).unwrap();
    std::os::unix::fs::symlink(&real, &alias).unwrap();
    let rooted = RootedDir::open(&alias).unwrap();
    fs::remove_file(&alias).unwrap();
    std::os::unix::fs::symlink(&outside, &alias).unwrap();

    rooted
        .persist_immutable_bytes(&alias.join("claimed.bin"), b"root-fd", "alias-swap")
        .unwrap();
    assert_eq!(fs::read(real.join("claimed.bin")).unwrap(), b"root-fd");
    assert!(!outside.join("claimed.bin").exists());
}

#[cfg(unix)]
#[test]
fn rooted_output_stays_on_opened_root_fd_after_ancestor_swap() {
    let dir = tempdir().unwrap();
    let parent = dir.path().join("parent");
    let requested_root = parent.join("root");
    fs::create_dir_all(&requested_root).unwrap();
    let rooted = RootedDir::open(&requested_root).unwrap();
    let parked = dir.path().join("parked");
    fs::rename(&parent, &parked).unwrap();
    fs::create_dir_all(&requested_root).unwrap();

    rooted
        .persist_immutable_bytes(
            &requested_root.join("ancestor.bin"),
            b"opened-root",
            "ancestor-swap",
        )
        .unwrap();
    assert_eq!(
        fs::read(parked.join("root/ancestor.bin")).unwrap(),
        b"opened-root"
    );
    assert!(!requested_root.join("ancestor.bin").exists());
}

#[cfg(unix)]
#[test]
fn rooted_reader_rejects_fifo_without_waiting_for_a_writer() {
    use std::os::unix::ffi::OsStrExt as _;

    let dir = tempdir().unwrap();
    let fifo = dir.path().join("input.fifo");
    let name = std::ffi::CString::new(fifo.as_os_str().as_bytes()).unwrap();
    assert_eq!(unsafe { libc::mkfifo(name.as_ptr(), 0o600) }, 0);
    let rooted = RootedDir::open(dir.path()).unwrap();
    let started = std::time::Instant::now();
    let error = rooted.read_limited(&fifo, 1024).expect_err("fifo");
    assert!(error.to_string().contains("NOT_REGULAR"));
    assert!(started.elapsed() < std::time::Duration::from_secs(1));
}
