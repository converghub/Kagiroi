//! Executes the production UART syscall and prepared copy loop together.
//! Only MMIO, address preparation/identity and physical translation are fake;
//! this is host regression evidence, not a guest or page-table custody proof.
#![allow(
    dead_code,
    reason = "include complete production adapters in a focused host harness"
)]

extern crate alloc;

use arch::aarch64::paging::observe_user_mapping_for_lease;
use std::cell::RefCell;
use std::collections::VecDeque;

const OWNER: u32 = (7 << abi::proc::PID_INDEX_BITS_V1) | 6;
const ROOT: u64 = 0x1000;

#[derive(Default)]
struct Hardware {
    input: VecDeque<u8>,
    start: u64,
    len: usize,
    writable: bool,
    identity_valid: bool,
    guards: usize,
    drained: usize,
    copies: usize,
}

thread_local! {
    static HARDWARE: RefCell<Hardware> = RefCell::new(Hardware::default());
}

struct UserCopyAddressCustodyV1 {
    start: u64,
    len: usize,
    root: u64,
    write: bool,
}

impl UserCopyAddressCustodyV1 {
    fn revalidate(&self) -> bool {
        HARDWARE.with_borrow(|hardware| {
            hardware.guards == 1
                && hardware.identity_valid
                && self.root == ROOT
                && self.start == hardware.start
                && self.len <= hardware.len
        })
    }
}

impl Drop for UserCopyAddressCustodyV1 {
    fn drop(&mut self) {
        HARDWARE.with_borrow_mut(|hardware| {
            assert_eq!(hardware.guards, 1);
            hardware.guards = 0;
        });
    }
}

fn phys_to_virt(address: u64) -> *mut u8 {
    address as *mut u8
}

#[path = "../src/arch/aarch64/usermode/copy/output.rs"]
mod output;
#[path = "../src/arch/aarch64/uart_rx_lease.rs"]
mod uart_rx_lease;

mod proc {
    pub fn current_pid() -> Option<u32> {
        Some(super::OWNER)
    }
}

mod arch {
    pub mod aarch64 {
        pub mod paging {
            pub fn observe_user_mapping_for_lease(root: u64, address: u64) -> Option<(u64, u32)> {
                crate::HARDWARE.with_borrow_mut(|hardware| {
                    assert_eq!(hardware.guards, 1, "copy must retain prepared custody");
                    let offset = address.checked_sub(hardware.start)?;
                    if root != crate::ROOT || offset >= hardware.len as u64 {
                        return None;
                    }
                    hardware.copies += 1;
                    Some((address, abi::mapping_lease::MAPPING_LEASE_PERM_WRITE))
                })
            }
        }

        pub mod uart {
            pub fn uart_read_byte() -> Option<u8> {
                crate::HARDWARE.with_borrow_mut(|hardware| {
                    assert_eq!(hardware.guards, 1, "prepare before draining UART");
                    let byte = hardware.input.pop_front()?;
                    hardware.drained += 1;
                    Some(byte)
                })
            }
        }

        pub mod usermode {
            pub mod copy {
                pub(crate) use crate::output::PreparedUserWriteV1;

                pub fn prepare_user_write_range(
                    start: u64,
                    len: usize,
                ) -> Result<PreparedUserWriteV1, ()> {
                    crate::HARDWARE.with_borrow_mut(|hardware| {
                        if !hardware.writable
                            || !hardware.identity_valid
                            || start != hardware.start
                            || len == 0
                            || len > hardware.len
                            || hardware.guards != 0
                        {
                            return Err(());
                        }
                        hardware.guards = 1;
                        Ok(PreparedUserWriteV1(crate::UserCopyAddressCustodyV1 {
                            start,
                            len,
                            root: crate::ROOT,
                            write: true,
                        }))
                    })
                }
            }
        }
    }
}

fn set_hardware(output: &mut [u8], input: &[u8], writable: bool) {
    HARDWARE.with_borrow_mut(|hardware| {
        assert_eq!(hardware.guards, 0);
        *hardware = Hardware {
            input: input.iter().copied().collect(),
            start: output.as_mut_ptr() as u64,
            len: output.len(),
            writable,
            identity_valid: true,
            ..Default::default()
        };
    });
}

#[test]
fn production_uart_short_full_empty_and_invalid_copyout() {
    use abi::syscall::{
        OPAQUE_UART_RX_LEASE_V1_MAX_READ_LEN as MAX, OPAQUE_UART_RX_LEASE_V1_OP_ACQUIRE as ACQUIRE,
        OPAQUE_UART_RX_LEASE_V1_OP_READ as READ, OPAQUE_UART_RX_LEASE_V1_OP_RELEASE as RELEASE,
    };
    use uart_rx_lease::sys_exo_opaque_uart_rx_lease_v1 as syscall;

    for (available, writable, expected) in [
        (1, true, 1),
        (MAX - 1, true, (MAX - 1) as isize),
        (MAX, true, MAX as isize),
        (0, true, -abi::errno::EAGAIN),
        (1, false, -abi::errno::EFAULT),
    ] {
        let input = (0..available)
            .map(|index| (index % 251) as u8)
            .collect::<Vec<_>>();
        let mut output = vec![0xa5; MAX];
        set_hardware(&mut output, &input, writable);
        let token = syscall(ACQUIRE, 0, 0, 0);
        assert!(token > 0);
        let actual = syscall(READ, token as u64, output.as_mut_ptr() as u64, MAX as u64);
        // Release before assertions so a failed case cannot strand the static
        // production lease and manufacture failures in later tests.
        assert_eq!(syscall(RELEASE, token as u64, 0, 0), 0);
        assert_eq!(
            actual, expected,
            "available={available}, writable={writable}"
        );
        let copied = if expected > 0 { expected as usize } else { 0 };
        assert_eq!(&output[..copied], &input[..copied]);
        assert!(output[copied..].iter().all(|byte| *byte == 0xa5));
        HARDWARE.with_borrow(|hardware| {
            assert_eq!(hardware.guards, 0);
            assert_eq!(hardware.drained, if writable { available } else { 0 });
            assert_eq!(hardware.input.len(), if writable { 0 } else { available });
        });
    }
}

#[test]
fn exact_copyout_stays_exact_and_revalidates_before_writing() {
    use arch::aarch64::usermode::copy::prepare_user_write_range;
    let mut buffer = vec![0xa5; 16];
    set_hardware(&mut buffer, &[], true);
    let prepared = prepare_user_write_range(buffer.as_mut_ptr() as u64, buffer.len()).unwrap();
    assert_eq!(prepared.copy_exact(&[7]), Err(()));
    assert_eq!(prepared.copy_exact_bounded(&[7]), Err(()));
    assert!(buffer.iter().all(|byte| *byte == 0xa5));
    prepared.copy_exact(&[7; 16]).unwrap();
    assert_eq!(buffer, [7; 16]);
    HARDWARE.with_borrow_mut(|hardware| hardware.identity_valid = false);
    assert_eq!(prepared.copy_exact(&[9; 16]), Err(()));
    assert_eq!(buffer, [7; 16]);
}

#[test]
fn prefix_copyout_rejects_empty_oversize_and_stale_identity() {
    use arch::aarch64::usermode::copy::prepare_user_write_range;
    for (length, identity_valid) in [(0, true), (17, true), (1, false)] {
        let mut buffer = vec![0xa5; 16];
        set_hardware(&mut buffer, &[], true);
        let prepared = prepare_user_write_range(buffer.as_mut_ptr() as u64, buffer.len()).unwrap();
        HARDWARE.with_borrow_mut(|hardware| hardware.identity_valid = identity_valid);
        assert_eq!(prepared.copy_prefix(&vec![7; length]), Err(()));
        assert_eq!(buffer, [0xa5; 16]);
        HARDWARE.with_borrow(|hardware| {
            assert_eq!(hardware.guards, 0);
            assert_eq!(hardware.copies, 0);
        });
    }
}

#[test]
fn prefix_copyout_crosses_page_boundary_without_touching_suffix() {
    use arch::aarch64::usermode::copy::prepare_user_write_range;
    let mut allocation = vec![0xa5; 0x3000];
    let base = allocation.as_mut_ptr() as usize;
    let offset = ((base + 0x1fff) & !0xfff) - 3 - base;
    let buffer = &mut allocation[offset..offset + 16];
    assert_eq!(buffer.as_ptr() as usize & 0xfff, 0xffd);
    set_hardware(buffer, &[], true);
    let prepared = prepare_user_write_range(buffer.as_mut_ptr() as u64, buffer.len()).unwrap();
    prepared.copy_prefix(&[7; 8]).unwrap();
    assert_eq!(&allocation[offset..offset + 8], &[7; 8]);
    assert!(allocation[..offset].iter().all(|byte| *byte == 0xa5));
    assert!(allocation[offset + 8..].iter().all(|byte| *byte == 0xa5));
    HARDWARE.with_borrow(|hardware| {
        assert_eq!(hardware.guards, 0);
        assert_eq!(hardware.copies, 2);
    });
}
