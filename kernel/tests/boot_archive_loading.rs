//! Execute the bound-read syscall body with controlled user copies and archive
//! lookup, and the same lazy range admission used by the unpublished builder.
#[path = "fixtures/source_order.rs"]
mod source_order;
use source_order::in_order;
use std::cell::RefCell;
thread_local! { static USER: RefCell<Vec<u8>> = RefCell::new(vec![0; 8192]); }
// The bound read's waiting copies (no lock held), over the same memory.
fn copy_unlocked_from_user(address: u64, bytes: &mut [u8]) -> Result<(), ()> {
    USER.with(|mem| {
        let start = usize::try_from(address).map_err(|_| ())?;
        bytes.copy_from_slice(
            mem.borrow()
                .get(start..start.checked_add(bytes.len()).ok_or(())?)
                .ok_or(())?,
        );
        Ok(())
    })
}
fn copy_unlocked_to_user(address: u64, bytes: &[u8]) -> Result<(), ()> {
    USER.with(|mem| {
        let start = usize::try_from(address).map_err(|_| ())?;
        mem.borrow_mut()
            .get_mut(start..start.checked_add(bytes.len()).ok_or(())?)
            .ok_or(())?
            .copy_from_slice(bytes);
        Ok(())
    })
}
mod storage {
    pub mod boot_namespace {
        pub fn archive_member_bytes(
            member: u32,
            digest: &[u8; 32],
        ) -> Result<&'static [u8], isize> {
            match (member, digest == &[4; 32]) {
                (8, true) => Ok(b"immutable archive text"),
                (8, false) => Err(-abi::errno::ESTALE),
                _ => Err(-abi::errno::ENOENT),
            }
        }
        pub fn with_global_rootfs_digest<T>(
            path: &str,
            digest: &[u8; 32],
            consume: impl FnOnce(&[u8]) -> Result<T, isize>,
        ) -> Result<T, isize> {
            match (path, digest == &[9; 32]) {
                ("/inline", true) => consume(b"inline boot data"),
                ("/inline", false) => Err(-abi::errno::ESTALE),
                _ => Err(-abi::errno::ENOENT),
            }
        }
    }
}
include!("../src/arch/aarch64/syscall/rootfs_bound_read.rs");
include!("../src/memory/arch/unpublished_file_range.rs");

fn read_archive(path: u64, len: u64, off: u64, out: u64, room: u64) -> isize {
    sys_exo_rootfs_read_bound(
        path,
        len,
        off,
        out,
        room,
        abi::rootfs::READ_ARCHIVE_MEMBER_MODE_V2,
    )
}

#[test]
fn global_bound_read_selects_the_global_view_and_rejects_the_retired_mode() {
    const GLOBAL: u64 = abi::rootfs::READ_GLOBAL_BOUND_MODE_V1;
    copy_unlocked_to_user(16, b"/inline").unwrap();
    copy_unlocked_to_user(64, &[9; 32]).unwrap();
    assert_eq!(read_archive(99, 0, 0, 64, 32), -abi::errno::ENOENT);
    assert_eq!(
        sys_exo_rootfs_read_bound(16, 7, 0, 64, 32, 0),
        -abi::errno::EINVAL
    );
    USER.with(|mem| assert_eq!(&mem.borrow()[64..96], &[9; 32]));
    assert_eq!(sys_exo_rootfs_read_bound(16, 7, 7, 64, 32, GLOBAL), 9);
    USER.with(|mem| assert_eq!(&mem.borrow()[64..73], b"boot data"));
    copy_unlocked_to_user(64, &[8; 32]).unwrap();
    assert_eq!(
        sys_exo_rootfs_read_bound(16, 7, 0, 64, 32, GLOBAL),
        -abi::errno::ESTALE
    );
    USER.with(|mem| assert_eq!(&mem.borrow()[64..96], &[8; 32]));
}

#[test]
fn bound_syscall_returns_only_the_requested_verified_window() {
    copy_unlocked_to_user(64, &[4; 32]).unwrap();
    assert_eq!(read_archive(8, 0, 10, 64, 32), 12);
    USER.with(|mem| assert_eq!(&mem.borrow()[64..76], b"archive text"));
    copy_unlocked_to_user(64, &[4; 32]).unwrap();
    assert_eq!(read_archive(8, 0, 100, 64, 32), 0);
    copy_unlocked_to_user(64, &[3; 32]).unwrap();
    assert_eq!(read_archive(8, 0, 0, 64, 32), -abi::errno::ESTALE);
    USER.with(|mem| assert_eq!(&mem.borrow()[64..96], &[3; 32]));
    assert_eq!(read_archive(8, 0, 0, 64, 31), -abi::errno::EINVAL);
    assert_eq!(read_archive(8, 0, 0, 8190, 32), -abi::errno::EFAULT);
    assert_eq!(read_archive(8, 1, 0, 64, 32), -abi::errno::EINVAL);
    assert_eq!(read_archive(0, 0, 0, 64, 32), -abi::errno::EINVAL);
    assert_eq!(read_archive(u64::MAX, 0, 0, 64, 32), -abi::errno::EINVAL);
}
#[test]
fn exec_file_journal_accepts_only_disjoint_eligible_immutable_spans() {
    static FILE: [u8; 8192] = [7; 8192];
    let range = abi::rootfs::InitialImageFileRangeV1 {
        file_len: 8192,
        digest: [8; 32],
        target: 0x310000000,
        len: 4096,
        file_offset: 4096,
        permissions: 5,
    };
    let mut rows = Vec::new();
    let file = |range| UnpublishedImageRange::File(range, &FILE);
    assert!(stage_unpublished_range(&mut rows, file(range), |_, _| false, |_, _| false).is_err());
    assert!(stage_unpublished_range(&mut rows, file(range), |_, _| true, |_, _| true).is_err());
    assert!(
        stage_unpublished_range(
            &mut rows,
            file(abi::rootfs::InitialImageFileRangeV1 {
                permissions: 7,
                ..range
            }),
            |_, _| true,
            |_, _| false
        )
        .is_err()
    );
    assert!(rows.is_empty());
    stage_unpublished_range(&mut rows, file(range), |_, _| true, |_, _| false).unwrap();
    assert!(stage_unpublished_range(&mut rows, file(range), |_, _| true, |_, _| false).is_err());
    assert_eq!(rows.len(), 1);
    let UnpublishedImageRange::File(kept, bytes) = &rows[0] else {
        panic!("file bytes must retain their exact source");
    };
    assert_eq!(kept.file_offset, 4096);
    assert!(core::ptr::eq(*bytes, &FILE[..]));
}

#[test]
fn zero_and_file_spans_share_one_disjoint_bounded_journal() {
    use abi::errno::{EBUSY, EINVAL};
    use abi::image_replacement::{MAX_OWN_LAZY_SPANS_V1, OWN_MAP_FD_LAZY_START_V1};
    const PAGE: u64 = 4096;
    const BASE: u64 = OWN_MAP_FD_LAZY_START_V1;
    static FILE: [u8; 4096] = [0x4d; 4096];
    let file = |target| {
        UnpublishedImageRange::File(
            abi::rootfs::InitialImageFileRangeV1 {
                file_len: FILE.len() as u64,
                digest: [0; 32],
                target,
                len: PAGE,
                file_offset: 0,
                permissions: 5,
            },
            &FILE,
        )
    };
    let zero = |address, len| UnpublishedImageRange::Zero { address, len };
    let reserve =
        |rows: &mut Vec<_>, span| stage_unpublished_range(rows, span, |_, _| true, |_, _| false);
    let mut rows = Vec::new();
    for (start, len) in [
        (BASE, 0),
        (BASE, 1),
        (BASE + 1, PAGE),
        (BASE - PAGE, PAGE),
        (BASE, u64::MAX - PAGE + 1),
        (abi::linux_memory::BREAK_BASE_V1, PAGE),
        (BASE | (1 << 56), PAGE),
    ] {
        assert_eq!(reserve(&mut rows, zero(start, len)), Err(EINVAL));
    }
    let bytes = 640 * 1024 * 1024;
    let limit = BASE + bytes;
    assert_eq!(
        stage_unpublished_range(&mut rows, zero(BASE, bytes), |_, _| false, |_, _| false),
        Err(EINVAL)
    );
    assert_eq!(
        stage_unpublished_range(
            &mut rows,
            zero(BASE, bytes),
            |_, _| true,
            |lo, hi| lo == BASE && hi == limit
        ),
        Err(EBUSY)
    );
    assert!(rows.is_empty());
    reserve(&mut rows, zero(BASE, bytes)).unwrap();
    for page in [BASE, BASE + bytes / 2, limit - PAGE] {
        assert!(rows[0].overlaps(page, page + PAGE));
        assert_eq!(reserve(&mut rows, file(page)), Err(EBUSY));
        assert_eq!(reserve(&mut rows, zero(page, PAGE)), Err(EBUSY));
    }
    assert!(!rows[0].overlaps(limit, limit + PAGE));
    reserve(&mut rows, file(limit)).unwrap();
    assert_eq!(reserve(&mut rows, zero(limit, PAGE * 2)), Err(EBUSY));
    assert_eq!(rows.len(), 2);
    for n in 2..MAX_OWN_LAZY_SPANS_V1 {
        let start = limit + (n as u64 - 1) * PAGE;
        let range = if n % 2 == 0 {
            zero(start, PAGE)
        } else {
            file(start)
        };
        reserve(&mut rows, range).unwrap();
    }
    let extra = limit + MAX_OWN_LAZY_SPANS_V1 as u64 * PAGE;
    assert_eq!(reserve(&mut rows, file(extra)), Err(EBUSY));
    assert_eq!(reserve(&mut rows, zero(extra, PAGE)), Err(EBUSY));
    assert_eq!(rows.len(), MAX_OWN_LAZY_SPANS_V1);
}

/// Wiring guard: the hardware transport is not executed on the host.
#[test]
fn exec_file_span_uses_the_immutable_executable_that_the_grant_pinned() {
    // The wire span only describes the request; none of it is authority.
    in_order(
        "proc/own_image_custody.rs",
        "fn map_boot(",
        &[
            "self.server_origin.ok_or(-EPERM)?",
            "let bytes = origin.source.main_bytes.0;",
            "digest: *origin.main_digest.as_bytes(),",
            "self.image.stage_file_range(&range, bytes)",
        ],
    );
    // An exec reaches public executables only: no fallback to the global view,
    // and the kernel's own length and digest of the bytes it holds admit them.
    in_order(
        "storage/boot_open.rs",
        "pub(crate) fn pinned_executable(",
        &[
            "resolve(\"/\", path, true)?",
            "node.public_executable(&resolved)?",
            "*file.content_digest",
        ],
    );
    let storage = compact(include_str!("../src/storage/boot_files.rs"));
    assert!(storage.contains("mode&0o005==0o005&&mode&0o6000==0"));
    assert!(storage.contains("!public_exec_mode(self.mode)"));
    in_order(
        "storage/boot_view_runtime.rs",
        "fn open_export(",
        &[
            "if pid != crate::storage::DISPLAYOS_PID { return Err(-abi::errno::EPERM); }",
            "name_walk::exported_member(",
            "resident_descriptors::install_readonly(",
        ],
    );
    let grant = compact(include_str!("../src/proc/resident_task.rs"));
    let capture = grant.find("crate::storage::boot_open::pinned_executable(executable)?;");
    let pin = grant.find("boot_namespace::pinned_entry(&resolved,bytes)");
    assert!(capture.unwrap() < pin.unwrap());
    let view = compact(include_str!("../src/storage/published_boot_index.rs"));
    assert!(view.contains("name==path&&core::ptr::eq(source,bytes)"));
}

fn compact(source: &str) -> String {
    source.split_whitespace().collect()
}

#[test]
fn exec_claim_names_a_catalog_member_and_the_custodian_rechecks_it() {
    in_order(
        "proc/own_image_custody.rs",
        "pub(crate) fn syscall(",
        &[
            "if !handles(args[0], args[1])",
            "let Some(caller) = super::current_pid()",
            "OP_CLAIM_SERVER_BUILD_V5 => claim_server_build(caller, args)",
        ],
    );
    in_order(
        "proc/own_image_custody.rs",
        "fn claim_server_build(",
        &[
            "require_server(caller)?",
            "connections::image_build_waiter(caller, id, slot, ticket)?",
            "image_build_grant(waiter)",
            "main_digest != origin.main_digest || source != origin.source",
            "copy_claim(output, ids, origin)?",
            "pin_server(origin)?",
            "OWN_IMAGES.lock()",
            "connections::with_image_build_waiter(",
            "images.claim_server(waiter, ticket, origin)",
        ],
    );
    let custodian = compact(include_str!(
        "../../libraryOS/linux_compat/src/workspace_client.rs"
    ));
    assert!(custodian.contains("record.slot.checked_add(1)?!=claim.boot_member"));
    assert!(custodian.contains("record.content_digest!=claim.boot_digest.as_bytes()"));
}

/// One immutable source for native reads and initial mapping.
#[test]
fn only_native_readers_fall_back_to_the_global_view_and_every_reader_checks_content() {
    // What "admit" means for an image range is executed here.
    let range = abi::rootfs::InitialImageFileRangeV1 {
        digest: [7; 32],
        file_len: 8192,
        file_offset: 4096,
        target: 0x40_0000,
        len: 4096,
        permissions: 5,
    };
    assert!(range.matches_source(8192, [7; 32]));
    assert!(!range.matches_source(8193, [7; 32]));
    assert!(!range.matches_source(8192, [8; 32]));
}
