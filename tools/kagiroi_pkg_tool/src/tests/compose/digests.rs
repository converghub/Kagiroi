//! 台帳は実際の通常ファイルだけを、パスごとに一行で表す。
use super::*;
use crate::compose::compose_rootfs;

const RECORD: &str = "opt/kagiroi/rootfs-file-digests-v1.txt";

#[test]
fn stale_duplicate_or_unreadable_rows_never_reach_the_next_generation() {
    let fx = Fixture::new();
    let options = compose_options(&fx);
    let store = init_store(&fx, &[], &[]);
    let digest = Sha256Digest::of(b"abc").to_hex();
    let correct = format!("{digest} 3 /bin/tool\n");
    for rows in [
        format!("{digest} 4 /bin/tool\n"),
        format!("{} 3 /bin/tool\n", Sha256Digest::of(b"xyz").to_hex()),
        format!("{digest} 3 /bin/missing\n"),
        format!("{digest} 3 /link\n"),
        format!("{digest} 3 /{RECORD}\n"),
        format!("{correct}{correct}"),
        format!("{digest} 3 bin/tool\n"),
        format!("{digest} 3 /bin/./tool\n"),
        "incomplete\n".to_string(),
    ] {
        write_base_archive(
            &options.base_dir,
            &newc(&[
                (RECORD, 0o100644, rows.as_bytes()),
                ("bin/tool", 0o100755, b"abc"),
                ("link", 0o120777, b"bin/tool"),
            ]),
        );
        let error = compose_rootfs(&store, &options).unwrap_err();
        assert_eq!(
            error_code(&error),
            Some("PKG_TOOL_STORE_LAYOUT"),
            "{rows:?}"
        );
        assert!(!options.out_dir.exists());
    }
}

#[test]
fn retained_files_without_a_prior_row_are_hashed_and_named_exactly_once() {
    let fx = Fixture::new();
    let options = compose_options(&fx);
    let store = init_store(&fx, &[], &[]);
    write_base_archive(
        &options.base_dir,
        &newc(&[
            (RECORD, 0o100644, b""),
            ("./usr/share/a b", 0o100644, b"abc"),
            ("etc/empty", 0o100644, b""),
            ("link", 0o120777, b"etc/empty"),
        ]),
    );
    compose_rootfs(&store, &options).unwrap();
    let path = options.out_dir.join("rootfs.cpio");
    let entries = scan_base(&path).unwrap();
    let record = entries.iter().find(|entry| entry.name == RECORD).unwrap();
    let text = String::from_utf8(read_base_data(&path, record).unwrap()).unwrap();
    for (name, bytes) in [("usr/share/a b", &b"abc"[..]), ("etc/empty", b"")] {
        let row = format!(
            "{} {} /{name}",
            Sha256Digest::of(bytes).to_hex(),
            bytes.len()
        );
        assert_eq!(text.lines().filter(|line| *line == row).count(), 1);
    }
    assert!(!text.contains(" /link\n"));
}

#[test]
fn an_ambiguous_archive_cannot_supply_two_files_for_the_same_row() {
    let fx = Fixture::new();
    let options = compose_options(&fx);
    let store = init_store(&fx, &[], &[]);
    for archive in [
        newc(&[
            (RECORD, 0o100644, b""),
            ("usr/bin/a", 0o100755, b"a"),
            ("/usr/./bin/a", 0o100755, b"b"),
        ]),
        newc(&[(RECORD, 0o100644, b""), ("usr/bin/a\nb", 0o100755, b"a")]),
    ] {
        write_base_archive(&options.base_dir, &archive);
        assert_eq!(
            error_code(&compose_rootfs(&store, &options).unwrap_err()),
            Some("PKG_TOOL_STORE_LAYOUT")
        );
        assert!(!options.out_dir.exists());
    }
}
