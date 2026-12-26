//! A freestanding x86-64 smoke test for writes and anonymous page mappings.
#![cfg_attr(all(not(test), target_os = "none"), no_std)]
#![cfg_attr(all(not(test), target_os = "none"), no_main)]

#[cfg(all(not(test), not(target_os = "none")))]
fn main() -> std::process::ExitCode {
    eprintln!(
        "test_userprog runs on x86_64-unknown-none. Use cargo test --package test_userprog on the host."
    );
    std::process::ExitCode::from(2)
}

#[cfg(any(test, all(target_os = "none", target_arch = "x86_64")))]
mod probe {
    pub const PAGE_BYTES: usize = abi::linux_memory::PAGE_BYTES_V1 as usize;
    const READY: &[u8] = b"TEST_USERPROG READY\n";
    const WRITE: &[u8] = b"[TEST] Testing sys_write...\n";
    const PASSED: &[u8] = b"[TEST] All tests passed, now calling sys_exit...\n";

    #[derive(Clone, Copy, Debug, Eq, PartialEq)]
    pub enum PageError {
        Map,
        NotZeroed,
        Unmap,
    }

    pub fn check_zero_fill(page: &[u8; PAGE_BYTES]) -> Result<(), PageError> {
        if page.iter().any(|&byte| byte != 0) {
            return Err(PageError::NotZeroed);
        }
        Ok(())
    }

    pub fn check_mapping(
        address: usize,
        inspect: impl FnOnce() -> Result<(), PageError>,
        unmap: impl FnOnce(usize, usize) -> bool,
    ) -> Result<(), PageError> {
        if address == 0
            || !address.is_multiple_of(PAGE_BYTES)
            || address.checked_add(PAGE_BYTES).is_none()
        {
            return Err(PageError::Map);
        }
        let result = inspect();
        if !unmap(address, PAGE_BYTES) {
            return Err(PageError::Unmap);
        }
        result
    }

    pub fn run(
        mut write: impl FnMut(&[u8]) -> Option<usize>,
        check_page: impl FnOnce() -> Result<(), PageError>,
    ) -> i32 {
        let mut send = |message: &[u8]| write(message) == Some(message.len());
        if !send(READY) || !send(WRITE) {
            send(b"[TEST] sys_write failed or returned a short count\n");
            return 1;
        }
        if let Err(error) = check_page() {
            send(match error {
                PageError::Map => b"[TEST] anonymous mmap failed\n",
                PageError::NotZeroed => b"[TEST] anonymous page contained nonzero data\n",
                PageError::Unmap => b"[TEST] munmap failed\n",
            });
            return 1;
        }
        i32::from(!send(PASSED))
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn only_complete_writes_and_a_checked_page_can_pass() {
            let mut output = Vec::new();
            let status = run(
                |msg| {
                    output.extend_from_slice(msg);
                    Some(msg.len())
                },
                || check_zero_fill(&[0; PAGE_BYTES]),
            );
            assert_eq!(status, 0);
            assert_eq!(output, [READY, WRITE, PASSED].concat());
        }

        #[test]
        fn a_failed_or_short_write_fails_at_each_stage() {
            for fail_at in [READY, WRITE, PASSED] {
                for result in [
                    None,
                    Some(0),
                    Some(fail_at.len() - 1),
                    Some(fail_at.len() + 1),
                ] {
                    let mut checked = false;
                    let status = run(
                        |msg| {
                            if msg == fail_at {
                                result
                            } else {
                                Some(msg.len())
                            }
                        },
                        || {
                            checked = true;
                            Ok(())
                        },
                    );
                    assert_ne!(status, 0);
                    assert_eq!(checked, fail_at == PASSED);
                }
            }
        }

        #[test]
        fn failed_mapping_cannot_report_success() {
            for failure in [PageError::Map, PageError::NotZeroed, PageError::Unmap] {
                let mut success = false;
                let status = run(
                    |msg| {
                        success |= msg == PASSED;
                        Some(msg.len())
                    },
                    || Err(failure),
                );
                assert_ne!(status, 0);
                assert!(!success);
            }
        }

        #[test]
        fn invalid_addresses_are_never_accessed() {
            for address in [0, 1, PAGE_BYTES + 1, usize::MAX - (PAGE_BYTES - 1)] {
                let result = check_mapping(
                    address,
                    || panic!("read invalid page"),
                    |_, _| panic!("unmapped invalid page"),
                );
                assert_eq!(result, Err(PageError::Map));
            }
        }

        #[test]
        fn release_the_returned_address_even_after_a_failed_inspection() {
            let address = 17 * PAGE_BYTES;
            for inspection in [Ok(()), Err(PageError::NotZeroed)] {
                for released in [true, false] {
                    let inspected = std::cell::Cell::new(false);
                    let mut unmapped = None;
                    let result = check_mapping(
                        address,
                        || {
                            inspected.set(true);
                            inspection
                        },
                        |base, len| {
                            assert!(inspected.get());
                            unmapped = Some((base, len));
                            released
                        },
                    );
                    assert_eq!(unmapped, Some((address, PAGE_BYTES)));
                    assert_eq!(
                        result,
                        if released {
                            inspection
                        } else {
                            Err(PageError::Unmap)
                        }
                    );
                }
            }
        }

        #[test]
        fn checks_the_entire_mapping() {
            for index in [0, 4, PAGE_BYTES - 1] {
                let mut page = [0; PAGE_BYTES];
                page[index] = 1;
                assert_eq!(check_zero_fill(&page), Err(PageError::NotZeroed));
            }
        }
    }
}

#[cfg(all(not(test), target_os = "none"))]
mod guest {
    use core::panic::PanicInfo;
    use linked_list_allocator::LockedHeap;
    use linux_compat::{sys_exit, sys_write};

    // linux_compat records and retires mappings in a Vec. Keep its bookkeeping
    // separate from the one read-only page under test.
    const HEAP_BYTES: usize = 16 * 1024;
    static mut HEAP: [u8; HEAP_BYTES] = [0; HEAP_BYTES];

    #[global_allocator]
    static ALLOCATOR: LockedHeap = LockedHeap::empty();

    #[unsafe(no_mangle)]
    pub extern "C" fn _start(_boot_info: *const u8) -> ! {
        // SAFETY: This is the sole, single-threaded process entry. Only the
        // allocator accesses these static bytes after initialization.
        unsafe {
            ALLOCATOR
                .lock()
                .init(core::ptr::addr_of_mut!(HEAP).cast(), HEAP_BYTES);
        }
        #[cfg(target_arch = "x86_64")]
        sys_exit(super::probe::run(
            |msg| sys_write(1, msg.as_ptr(), msg.len()).ok(),
            check_page,
        ));
        #[cfg(not(target_arch = "x86_64"))]
        sys_exit(2);
    }

    #[cfg(target_arch = "x86_64")]
    fn check_page() -> Result<(), super::probe::PageError> {
        use super::probe::{PAGE_BYTES, PageError, check_mapping, check_zero_fill};
        use abi::linux_memory::{MAP_ANONYMOUS, MAP_PRIVATE, PROT_READ};
        use linux_compat::{sys_mmap, sys_munmap};

        let address = sys_mmap(
            0,
            PAGE_BYTES,
            PROT_READ as i32,
            (MAP_PRIVATE | MAP_ANONYMOUS) as i32,
            -1,
            0,
        )
        .map_err(|_| PageError::Map)?;
        check_mapping(
            address,
            || {
                // SAFETY: mmap returned one readable private page, used only
                // by this thread. The borrow ends before check_mapping unmaps it.
                check_zero_fill(unsafe { &*(address as *const [u8; PAGE_BYTES]) })
            },
            |base, len| sys_munmap(base, len).is_ok(),
        )
    }

    #[panic_handler]
    fn panic(_info: &PanicInfo) -> ! {
        let msg = b"[TEST] PANIC!\n";
        let _ = sys_write(2, msg.as_ptr(), msg.len());
        sys_exit(1);
    }
}
