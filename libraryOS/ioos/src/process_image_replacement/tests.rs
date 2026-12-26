use super::*;
use alloc::vec;

pub(super) fn elf_bytes() -> Vec<u8> {
    let mut bytes = vec![0u8; 4096];
    bytes[..7].copy_from_slice(b"\x7fELF\x02\x01\x01");
    bytes[16..18].copy_from_slice(&2u16.to_le_bytes());
    let machine = if cfg!(target_arch = "aarch64") {
        183u16
    } else {
        62u16
    };
    bytes[18..20].copy_from_slice(&machine.to_le_bytes());
    bytes[20..24].copy_from_slice(&1u32.to_le_bytes());
    bytes[24..32].copy_from_slice(&0x400200u64.to_le_bytes());
    bytes[32..40].copy_from_slice(&64u64.to_le_bytes());
    bytes[52..54].copy_from_slice(&64u16.to_le_bytes());
    bytes[54..56].copy_from_slice(&56u16.to_le_bytes());
    bytes[56..58].copy_from_slice(&1u16.to_le_bytes());
    bytes[64..68].copy_from_slice(&1u32.to_le_bytes());
    bytes[68..72].copy_from_slice(&5u32.to_le_bytes());
    bytes[80..88].copy_from_slice(&0x400000u64.to_le_bytes());
    bytes[96..104].copy_from_slice(&4096u64.to_le_bytes());
    bytes[104..112].copy_from_slice(&8192u64.to_le_bytes());
    bytes
}

#[test]
fn exact_rootfs_reader_rejects_trim_before_effect_and_does_not_search_candidates() {
    for path in ["/usr/bin/tool ", " /usr/bin/tool", "relative", ""] {
        let calls = core::cell::Cell::new(0);
        assert_eq!(
            read_exact_rootfs_file_with(
                path,
                MAX_SNAPSHOT_BYTES,
                |_, _| {
                    calls.set(calls.get() + 1);
                    Ok(())
                },
                |_, _, _| {
                    calls.set(calls.get() + 1);
                    Ok(0)
                }
            ),
            Err(abi::errno::EINVAL as i32)
        );
        assert_eq!(calls.get(), 0);
    }
    let mut names = Vec::new();
    assert_eq!(
        read_exact_rootfs_file_with(
            "/lib/tool",
            MAX_SNAPSHOT_BYTES,
            |path, _| {
                names.push(String::from(path));
                Err(abi::errno::ENOENT as i32)
            },
            |_, _, _| panic!("must not read after metadata failure")
        ),
        Err(abi::errno::ENOENT as i32)
    );
    assert_eq!(names, vec!["/lib/tool"]);
    let mut offsets = Vec::new();
    let bytes = read_exact_rootfs_file_with(
        "/usr/bin/tool",
        MAX_SNAPSHOT_BYTES,
        |_, out| {
            out.copy_from_slice(rootfs_metadata(b"ELF").bytes());
            Ok(())
        },
        |_, offset, out| {
            offsets.push(offset);
            if offset == 0 {
                out[..3].copy_from_slice(b"ELF");
                Ok(3)
            } else {
                Ok(0)
            }
        },
    )
    .unwrap();
    assert_eq!(bytes, b"ELF");
    assert_eq!(offsets, vec![0]);
}

fn rootfs_metadata(bytes: &[u8]) -> abi::rootfs::MetadataV2 {
    abi::rootfs::MetadataV2::build(abi::rootfs::MetadataValuesV2 {
        kind: abi::rootfs::KIND_FILE_V1,
        mode: 0o755,
        archive_member: 5,
        byte_len: bytes.len() as u64,
        view: wire::ROOTFS_VIEW_KERNEL_GLOBAL_V1,
        content_digest: Sha256::digest(bytes).into(),
    })
    .unwrap()
}

#[test]
fn exact_rootfs_reader_fills_its_snapshot_across_short_multi_page_reads() {
    let image: Vec<u8> = (0..130_007).map(|n| (n % 239) as u8).collect();
    let mut reads = Vec::new();
    let snapshot = read_exact_rootfs_file_with(
        "/bin/tool",
        MAX_SNAPSHOT_BYTES,
        |_, out| {
            out.copy_from_slice(rootfs_metadata(&image).bytes());
            Ok(())
        },
        |_, offset, out| {
            reads.push((offset, out.len()));
            let n = out.len().min(48 * 1024);
            out[..n].copy_from_slice(&image[offset..offset + n]);
            Ok(n)
        },
    )
    .unwrap();
    assert_eq!(snapshot, image);
    assert_eq!(reads, [(0, 130_007), (49_152, 80_855), (98_304, 31_703)]);
}

#[test]
fn rootfs_facts_require_regular_executable_matching_view_and_bounded_length() {
    for case in 0..6 {
        let mut facts = rootfs_metadata(b"ELF").values();
        let expected = match case {
            0 => {
                facts.kind = abi::rootfs::KIND_DIRECTORY_V1;
                facts.archive_member = 0;
                abi::errno::EACCES
            }
            1 => {
                facts.mode = 0o644;
                abi::errno::EACCES
            }
            2 => {
                facts.view = 9;
                abi::errno::EACCES
            }
            3 => {
                facts.byte_len = MAX_SNAPSHOT_BYTES as u64 + 1;
                abi::errno::E2BIG
            }
            4 => {
                facts.byte_len = 0;
                abi::errno::ENOEXEC
            }
            _ => abi::errno::EIO,
        } as i32;
        let mut raw = *abi::rootfs::MetadataV2::build(facts).unwrap().bytes();
        if case == 5 {
            raw[0] ^= 1;
        }
        let calls = core::cell::Cell::new(0);
        assert_eq!(
            read_exact_rootfs_file_with(
                "/usr/bin/tool",
                MAX_SNAPSHOT_BYTES,
                |_, out| {
                    out.copy_from_slice(&raw);
                    Ok(())
                },
                |_, _, _| {
                    calls.set(calls.get() + 1);
                    Ok(0)
                }
            ),
            Err(expected)
        );
        assert_eq!(calls.get(), 0);
    }
}

#[test]
fn metadata_admits_large_executables_and_rejects_an_interpreter_above_the_remaining_budget() {
    let mut facts = rootfs_metadata(b"ELF").values();
    facts.byte_len = 40_622_272;
    let raw = *abi::rootfs::MetadataV2::build(facts).unwrap().bytes();
    for (limit, expected) in [
        (MAX_SNAPSHOT_BYTES, abi::errno::EINTR),
        (MAX_SNAPSHOT_BYTES - 10 * 1024 * 1024, abi::errno::E2BIG),
    ] {
        let mut reads = 0;
        let result = read_exact_rootfs_file_with(
            "/bin/tool",
            limit,
            |_, out| {
                *out = raw;
                Ok(())
            },
            |_, _, _| {
                reads += 1;
                Err(abi::errno::EINTR as i32)
            },
        );
        assert_eq!(result, Err(expected as i32));
        assert_eq!(reads, usize::from(expected == abi::errno::EINTR));
    }
}

#[test]
fn mutable_file_content_short_read_and_overreported_chunk_never_form_a_snapshot() {
    for case in 0..3 {
        let result = read_exact_rootfs_file_with(
            "/usr/bin/tool",
            MAX_SNAPSHOT_BYTES,
            |_, out| {
                out.copy_from_slice(rootfs_metadata(b"ELF").bytes());
                Ok(())
            },
            |_, offset, out| match case {
                0 => {
                    out.copy_from_slice(b"ELX");
                    Ok(3)
                }
                1 if offset == 0 => {
                    out[0] = b'E';
                    Ok(1)
                }
                1 => Ok(0),
                _ => Ok(out.len() + 1),
            },
        );
        assert_eq!(result, Err(abi::errno::EIO as i32));
    }
}

#[test]
fn installed_images_share_one_whole_read_budget() {
    // One rule for every installed path: no application has a budget of its
    // own. Mounted workspace executables keep the ordinary budget.
    for (path, expected) in [
        (
            libos_common::spawn_policy::OFFICIAL_CODEX_AARCH64_PATH,
            image_budget::INSTALLED_WHOLE_BYTES,
        ),
        (
            "/usr/lib/chromium/chromium",
            image_budget::INSTALLED_WHOLE_BYTES,
        ),
        ("/usr/local/bin/claude", image_budget::INSTALLED_WHOLE_BYTES),
        ("/usr/bin/codex", image_budget::INSTALLED_WHOLE_BYTES),
        ("/tmp/codex", image_budget::WHOLE_BYTES),
        ("/tmp", image_budget::WHOLE_BYTES),
    ] {
        let snapshot = resolve_snapshot_with(path, |exact, budget| {
            if exact == path {
                assert_eq!(budget, expected, "{path}");
            }
            Ok(elf_bytes())
        });
        assert!(snapshot.is_ok());
    }
    let expected = if cfg!(feature = "dawn-browser-image") {
        288 * 1024 * 1024
    } else if cfg!(feature = "codex-guest-image") {
        200 * 1024 * 1024
    } else {
        image_budget::WHOLE_BYTES
    };
    assert_eq!(image_budget::INSTALLED_WHOLE_BYTES, expected);
}

#[test]
fn only_images_past_the_whole_budget_are_read_in_windows() {
    let whole = image_budget::WHOLE_BYTES as u64;
    assert!(!image_budget::reads_in_windows(0));
    assert!(!image_budget::reads_in_windows(whole));
    assert!(image_budget::reads_in_windows(whole + 1));
    // The Claude Code 2.1.332 image (C0 survey) and the Dawn Chromium image.
    assert!(image_budget::reads_in_windows(385_475_840));
    assert!(image_budget::reads_in_windows(282_921_888));
    // A file of a file system has no length limit; the windowed reader holds
    // one window at a time.
    assert!(image_budget::reads_in_windows(u64::MAX));
    assert_eq!(
        image_budget::WINDOW_BYTES,
        abi::rootfs::MAX_IMAGE_READ_BYTES
    );
    assert!(image_budget::WHOLE_BYTES <= image_budget::INSTALLED_WHOLE_BYTES);
}

#[test]
fn explicit_snapshot_reader_uses_only_the_exact_retained_interpreter_path() {
    let mut main = elf_bytes();
    let interp = elf_bytes();
    let path = "/lib/ld-linux-aarch64.so.1";
    main[56..58].copy_from_slice(&2u16.to_le_bytes());
    let ph = 64 + 56;
    main[ph..ph + 4].copy_from_slice(&3u32.to_le_bytes());
    main[ph + 8..ph + 16].copy_from_slice(&1024u64.to_le_bytes());
    main[ph + 32..ph + 40].copy_from_slice(&((path.len() + 1) as u64).to_le_bytes());
    main[1024..1024 + path.len()].copy_from_slice(path.as_bytes());
    let mut calls = Vec::new();
    let snapshot = resolve_snapshot_with("/usr/bin/highlight", |exact, limit| {
        calls.push((String::from(exact), limit));
        match exact {
            "/usr/bin/highlight" => Ok(main.clone()),
            p if p == path => Ok(interp.clone()),
            _ => panic!("unexpected alias"),
        }
    })
    .unwrap();
    // An installed path has the one installed budget (`image_budget`).
    let budget = image_budget::whole_budget_for("/usr/bin/highlight");
    assert_eq!(
        calls,
        vec![
            (String::from("/usr/bin/highlight"), budget),
            (String::from(path), budget - main.len())
        ]
    );
    assert_eq!(snapshot.main_bytes(), main);
    assert_eq!(snapshot.interp_bytes(), Some(interp.as_slice()));
    assert_eq!(snapshot.interp_path(), Some(path));
}

#[test]
fn owned_snapshot_preserves_reader_backing_and_shared_validation_digest() {
    let main = elf_bytes();
    let expected = ResolvedLinuxElfSnapshot::from_exact_parts(&main, None)
        .unwrap()
        .digest();
    let original_pointer = main.as_ptr();
    let mut retained = Some(main);
    let snapshot =
        resolve_snapshot_with("/usr/bin/highlight", |_, _| Ok(retained.take().unwrap())).unwrap();
    assert_eq!(snapshot.main_bytes().as_ptr(), original_pointer);
    assert_eq!(snapshot.digest(), expected);
    for (main, interp) in [
        (vec![0; 4096], None),
        (
            elf_bytes(),
            Some((String::from("/lib/unrequested.so"), elf_bytes())),
        ),
    ] {
        assert!(ResolvedLinuxElfSnapshot::from_exact_owned_parts(main, interp).is_err());
    }
}

#[test]
fn public_exec_metadata_never_falls_back_to_global_setid_or_mutable_contents() {
    let bytes = b"immutable";
    let base = rootfs_metadata(bytes).values();
    for (view, mode, read, expected) in [
        (wire::ROOTFS_VIEW_KERNEL_GLOBAL_V1, 0o755, true, false),
        (abi::rootfs::PUBLIC_EXEC_VIEW_V1, 0o700, true, false),
        (abi::rootfs::PUBLIC_EXEC_VIEW_V1, 0o4755, true, false),
        (abi::rootfs::PUBLIC_EXEC_VIEW_V1, 0o755, false, false),
        (abi::rootfs::PUBLIC_EXEC_VIEW_V1, 0o755, true, true),
    ] {
        let metadata =
            abi::rootfs::MetadataV2::build(abi::rootfs::MetadataValuesV2 { view, mode, ..base })
                .unwrap();
        let data = read_exact_exec_file_in_view(
            abi::rootfs::PUBLIC_EXEC_VIEW_V1,
            "/bin/test",
            1024,
            |_, out| {
                out.copy_from_slice(metadata.bytes());
                Ok(())
            },
            |_, facts, _, out| {
                assert_eq!(facts.content_digest, base.content_digest);
                if read {
                    out.copy_from_slice(bytes)
                } else {
                    out.fill(0)
                };
                (Ok(out.len()), None)
            },
            &Collector::new(None, libos_common::control_retirement_probe::sample_counter),
        );
        assert_eq!(data.is_ok(), expected, "view={view} mode={mode:o}");
        if let Ok((image, digest)) = data {
            assert_eq!(image, bytes);
            assert_eq!(digest, base.content_digest);
        }
    }
}
