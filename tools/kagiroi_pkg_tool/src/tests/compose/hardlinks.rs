//! newc の展開ツールを介さず、ゲストが読む見出しと内容を直接確かめる。
use super::*;
use crate::compose::compose_rootfs;

const RECORD: &str = "opt/kagiroi/rootfs-file-digests-v1.txt";

fn number(header: &[u8], index: usize) -> u32 {
    let i = 6 + 8 * index;
    u32::from_str_radix(std::str::from_utf8(&header[i..i + 8]).unwrap(), 16).unwrap()
}

fn entry<'a>(archive: &'a [u8], path: &str) -> (&'a [u8], &'a [u8]) {
    let mut offset = 0;
    loop {
        let header = &archive[offset..offset + 110];
        assert_eq!(&header[..6], b"070701");
        let end = offset + 110 + number(header, 11) as usize;
        let name = std::str::from_utf8(&archive[offset + 110..end - 1]).unwrap();
        assert_ne!(name, "TRAILER!!!", "missing {path}");
        let data = end.next_multiple_of(4);
        let next = data + number(header, 6) as usize;
        if name == path {
            return (header, &archive[data..next]);
        }
        offset = next.next_multiple_of(4);
    }
}

fn linked_archive(items: &[(&str, u32, &[u8], &[u8])]) -> Vec<u8> {
    let mut rows = String::new();
    let mut files = Vec::new();
    for &(path, _, body, expected) in items {
        rows.push_str(&format!(
            "{} {} /{path}\n",
            Sha256Digest::of(expected).to_hex(),
            expected.len()
        ));
        files.push((path, 0o100755, body));
    }
    files.push((RECORD, 0o100644, rows.as_bytes()));
    let mut archive = newc(&files);
    let mut offset = 0;
    for &(name, dev, data, _) in items {
        let count = items.iter().filter(|(_, d, _, _)| *d == dev).count();
        for (field, value) in [
            (0, 91),
            (2, 111),
            (3, 222),
            (4, count as u32),
            (7, 7),
            (8, dev),
        ] {
            let start = offset + 6 + field * 8;
            archive[start..start + 8].copy_from_slice(format!("{value:08x}").as_bytes());
        }
        offset += (111 + name.len()).next_multiple_of(4) + data.len().next_multiple_of(4);
    }
    archive
}

#[test]
fn the_bytes_can_come_first_or_last_or_from_an_omitted_name() {
    let fx = Fixture::new();
    let mut options = compose_options(&fx);
    let store = init_store(&fx, &[], &[]);
    let first = b"first file";
    let second = b"second file";
    let archive = linked_archive(&[
        ("usr/bin/a", 1, b"", first),
        ("usr/bin/b", 2, second, second),
        ("usr/bin/c", 2, b"", second),
        ("usr/bin/d", 1, first, first),
        ("usr/bin/e", 3, b"", b""),
        ("usr/bin/f", 3, b"", b""),
    ]);
    write_base_archive(&options.base_dir, &archive);
    for omitted in [false, true] {
        if omitted {
            options.out_dir = fx.path("omitted");
            options.omit = vec!["usr/bin/b".into(), "usr/bin/d".into()];
        }
        let report = compose_rootfs(&store, &options).unwrap();
        let bytes = fs::read(options.out_dir.join("rootfs.cpio")).unwrap();
        assert_eq!(bytes.len() as u64, report["rootfs_bytes"]);
        let mut inos = std::collections::BTreeSet::new();
        for (path, expected) in [
            ("usr/bin/a", &first[..]),
            ("usr/bin/c", second),
            ("usr/bin/e", b""),
            ("usr/bin/f", b""),
        ] {
            let (header, body) = entry(&bytes, path);
            assert_eq!(body, expected, "{path}");
            assert_eq!(number(header, 1), 0o100755);
            assert_eq!((number(header, 2), number(header, 3)), (111, 222));
            assert_eq!(number(header, 4), 1);
            assert!(inos.insert((number(header, 8), number(header, 0))));
        }
        if !omitted {
            assert_eq!(entry(&bytes, "usr/bin/b").1, second);
            assert_eq!(entry(&bytes, "usr/bin/d").1, first);
            options.out_dir = fx.path("over-limit");
            options.max_bytes = bytes.len() as u64 - 1;
            let err = compose_rootfs(&store, &options).unwrap_err();
            assert_eq!(error_code(&err), Some("PKG_TOOL_ROOTFS_TOO_LARGE"));
            assert!(!options.out_dir.exists());
            options.max_bytes = crate::compose::BROKER_ROOTFS_LIMIT;
        }
    }
}

#[test]
fn replaced_and_omitted_donors_do_not_change_other_names_or_expand_large_siblings() {
    let fx = Fixture::new();
    let mut options = compose_options(&fx);
    let package = fx
        .pack_fhs_tar(
            "replacement",
            &fhs_manifest("replacement", "", ""),
            &[file_member("usr/lib/a.so", b"new", 0o644)],
            KeyChoice::Dev,
        )
        .unwrap();
    let store = init_store(&fx, &[package], &[]);
    let big = vec![42; 100_000];
    let archive = linked_archive(&[
        ("usr/lib/a.so", 1, &big, &big),
        ("usr/lib/b.so", 1, b"", &big),
        ("usr/lib/c.so", 1, b"", &big),
        ("usr/lib/d.so", 1, b"", &big),
    ]);
    write_base_archive(&options.base_dir, &archive);
    options.omit = vec!["usr/lib/b.so".to_string()];
    options.max_bytes = 150_000;
    compose_rootfs(&store, &options).unwrap();
    let bytes = fs::read(options.out_dir.join("rootfs.cpio")).unwrap();
    assert_eq!(entry(&bytes, "usr/lib/a.so").1, b"new");
    assert!(entry(&bytes, "usr/lib/c.so").1 == big);
    let (header, body) = entry(&bytes, "usr/lib/d.so");
    assert_eq!(number(header, 1) & 0o170000, 0o120000);
    assert_eq!(body, b"c.so");
    let rows = std::str::from_utf8(entry(&bytes, RECORD).1).unwrap();
    assert!(rows.contains(" 3 /usr/lib/a.so\n"));
    assert!(rows.contains(" 100000 /usr/lib/c.so\n"));
    assert!(!rows.contains(" /usr/lib/b.so\n"));
    assert!(!rows.contains(" /usr/lib/d.so\n"));
}

#[test]
fn conflicting_or_missing_link_contents_never_publish_an_archive() {
    let fx = Fixture::new();
    let options = compose_options(&fx);
    let store = init_store(&fx, &[], &[]);
    for (a, b, expected) in [
        (&b"aaa"[..], &b"bbb"[..], &b"aaa"[..]),
        (b"", b"", b"aaa"),
        (b"", b"abc", b"def"),
    ] {
        let archive = linked_archive(&[("bin/a", 1, a, expected), ("bin/b", 1, b, expected)]);
        write_base_archive(&options.base_dir, &archive);
        assert!(compose_rootfs(&store, &options).is_err());
        assert!(!options.out_dir.exists());
    }
}
