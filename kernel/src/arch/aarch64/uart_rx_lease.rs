//! Policy-free, generation-bound ownership of the AArch64 UART RX drain.
//!
//! The lease does not interpret the bytes or know their consumer. Its only
//! job is to make the legacy keyboard poller, legacy `SYS_READ`, lease
//! acquisition, exact lease reads, and release mutually exclusive.

use alloc::vec::Vec;
use core::sync::atomic::{AtomicU32, AtomicU64, Ordering};

use crate::arch::aarch64::uart::uart_read_byte;
use crate::arch::aarch64::usermode::copy::prepare_user_write_range;

const RX_ACCESS_IDLE_V1: u64 = 0;
const RX_ACCESS_LEGACY_V1: u64 = u64::MAX;
const RX_ACCESS_TRANSITION_V1: u64 = u64::MAX - 1;
const RX_LEASE_TOKEN_MAX_V1: u32 = i32::MAX as u32;
const RX_LEASE_TOKEN_EXHAUSTED_V1: u32 = RX_LEASE_TOKEN_MAX_V1 + 1;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum OpaqueUartRxLeaseErrorV1 {
    Busy,
    Exhausted,
    Invalid,
    Stale,
}

impl OpaqueUartRxLeaseErrorV1 {
    const fn errno(self) -> isize {
        match self {
            Self::Busy => abi::errno::EBUSY,
            Self::Exhausted => abi::errno::ERANGE,
            Self::Invalid => abi::errno::EINVAL,
            Self::Stale => abi::errno::ESTALE,
        }
    }
}

#[must_use = "dropping this guard releases the serialized UART RX access"]
pub(crate) struct UartRxAccessGuardV1<'a> {
    gate: &'a AtomicU64,
}

impl Drop for UartRxAccessGuardV1<'_> {
    fn drop(&mut self) {
        // Only the successful CAS holder can reach this guard, and no other
        // transition may mutate a non-idle access gate.
        self.gate.store(RX_ACCESS_IDLE_V1, Ordering::Release);
    }
}

struct OpaqueUartRxLeaseStateV1 {
    lease_identity: AtomicU64,
    access_gate: AtomicU64,
    next_token: AtomicU32,
}

impl OpaqueUartRxLeaseStateV1 {
    const fn new() -> Self {
        Self::with_next_token(1)
    }

    const fn with_next_token(next_token: u32) -> Self {
        Self {
            lease_identity: AtomicU64::new(0),
            access_gate: AtomicU64::new(RX_ACCESS_IDLE_V1),
            next_token: AtomicU32::new(next_token),
        }
    }

    fn exact_identity(owner_pid: u32, token: u32) -> Result<u64, OpaqueUartRxLeaseErrorV1> {
        if !abi::proc::exact_pid_identity_is_valid_v1(owner_pid)
            || token == 0
            || token > RX_LEASE_TOKEN_MAX_V1
        {
            return Err(OpaqueUartRxLeaseErrorV1::Invalid);
        }
        let identity = (u64::from(token) << 32) | u64::from(owner_pid);
        debug_assert_ne!(identity, RX_ACCESS_IDLE_V1);
        debug_assert_ne!(identity, RX_ACCESS_LEGACY_V1);
        debug_assert_ne!(identity, RX_ACCESS_TRANSITION_V1);
        Ok(identity)
    }

    fn try_access(&self, marker: u64) -> Result<UartRxAccessGuardV1<'_>, OpaqueUartRxLeaseErrorV1> {
        self.access_gate
            .compare_exchange(
                RX_ACCESS_IDLE_V1,
                marker,
                Ordering::AcqRel,
                Ordering::Acquire,
            )
            .map_err(|_| OpaqueUartRxLeaseErrorV1::Busy)?;
        Ok(UartRxAccessGuardV1 {
            gate: &self.access_gate,
        })
    }

    fn allocate_token(&self) -> Result<u32, OpaqueUartRxLeaseErrorV1> {
        self.next_token
            .fetch_update(Ordering::AcqRel, Ordering::Acquire, |current| {
                if current == 0 || current > RX_LEASE_TOKEN_MAX_V1 {
                    None
                } else if current == RX_LEASE_TOKEN_MAX_V1 {
                    Some(RX_LEASE_TOKEN_EXHAUSTED_V1)
                } else {
                    Some(current + 1)
                }
            })
            .map_err(|_| OpaqueUartRxLeaseErrorV1::Exhausted)
    }

    fn acquire(&self, owner_pid: u32) -> Result<u32, OpaqueUartRxLeaseErrorV1> {
        if !abi::proc::exact_pid_identity_is_valid_v1(owner_pid) {
            return Err(OpaqueUartRxLeaseErrorV1::Invalid);
        }
        let _transition = self.try_access(RX_ACCESS_TRANSITION_V1)?;
        if self.lease_identity.load(Ordering::Acquire) != 0 {
            return Err(OpaqueUartRxLeaseErrorV1::Busy);
        }
        let token = self.allocate_token()?;
        let identity = Self::exact_identity(owner_pid, token)?;
        self.lease_identity
            .compare_exchange(0, identity, Ordering::AcqRel, Ordering::Acquire)
            .map_err(|_| OpaqueUartRxLeaseErrorV1::Busy)?;
        Ok(token)
    }

    fn begin_legacy_read(&self) -> Result<UartRxAccessGuardV1<'_>, OpaqueUartRxLeaseErrorV1> {
        let guard = self.try_access(RX_ACCESS_LEGACY_V1)?;
        if self.lease_identity.load(Ordering::Acquire) != 0 {
            drop(guard);
            return Err(OpaqueUartRxLeaseErrorV1::Busy);
        }
        Ok(guard)
    }

    fn begin_exact_read(
        &self,
        owner_pid: u32,
        token: u32,
    ) -> Result<UartRxAccessGuardV1<'_>, OpaqueUartRxLeaseErrorV1> {
        let identity = Self::exact_identity(owner_pid, token)?;
        if self.lease_identity.load(Ordering::Acquire) != identity {
            return Err(OpaqueUartRxLeaseErrorV1::Stale);
        }
        let guard = self.try_access(identity)?;
        if self.lease_identity.load(Ordering::Acquire) != identity {
            drop(guard);
            return Err(OpaqueUartRxLeaseErrorV1::Stale);
        }
        Ok(guard)
    }

    fn release(&self, owner_pid: u32, token: u32) -> Result<(), OpaqueUartRxLeaseErrorV1> {
        let identity = Self::exact_identity(owner_pid, token)?;
        if self.lease_identity.load(Ordering::Acquire) != identity {
            return Err(OpaqueUartRxLeaseErrorV1::Stale);
        }
        let _transition = self.try_access(RX_ACCESS_TRANSITION_V1)?;
        self.lease_identity
            .compare_exchange(identity, 0, Ordering::AcqRel, Ordering::Acquire)
            .map_err(|_| OpaqueUartRxLeaseErrorV1::Stale)?;
        Ok(())
    }
}

static UART_RX_LEASE_STATE_V1: OpaqueUartRxLeaseStateV1 = OpaqueUartRxLeaseStateV1::new();

fn volatile_zeroize_uart_bytes_v1(bytes: &mut [u8]) {
    for byte in bytes {
        // The UART lease may carry an opaque authority payload. A normal
        // `fill(0)` can be removed as a dead store before the allocation is
        // released, so make the erasure itself observable to the compiler.
        unsafe { core::ptr::write_volatile(byte, 0) };
    }
    core::sync::atomic::compiler_fence(Ordering::SeqCst);
}

fn current_exact_owner_pid() -> Result<u32, isize> {
    let owner_pid = crate::proc::current_pid().ok_or(-abi::errno::ESRCH)?;
    if !abi::proc::exact_pid_identity_is_valid_v1(owner_pid) {
        return Err(-abi::errno::ESRCH);
    }
    Ok(owner_pid)
}

fn parse_token(raw: u64) -> Result<u32, isize> {
    let token = u32::try_from(raw).map_err(|_| -abi::errno::EINVAL)?;
    if token == 0 || token > RX_LEASE_TOKEN_MAX_V1 {
        return Err(-abi::errno::EINVAL);
    }
    Ok(token)
}

/// Attempts to reserve the UART drain for one legacy poll/read operation.
/// A failed attempt must not touch the UART.
pub(crate) fn try_begin_legacy_uart_rx_v1() -> Option<UartRxAccessGuardV1<'static>> {
    UART_RX_LEASE_STATE_V1.begin_legacy_read().ok()
}

/// Implements the single, generic `OpaqueUartRxLeaseV1` syscall surface.
pub(crate) fn sys_exo_opaque_uart_rx_lease_v1(
    operation: u64,
    raw_token: u64,
    output_uva: u64,
    raw_len: u64,
) -> isize {
    let owner_pid = match current_exact_owner_pid() {
        Ok(owner_pid) => owner_pid,
        Err(error) => return error,
    };
    match operation {
        abi::syscall::OPAQUE_UART_RX_LEASE_V1_OP_ACQUIRE => {
            if raw_token != 0 || output_uva != 0 || raw_len != 0 {
                return -abi::errno::EINVAL;
            }
            UART_RX_LEASE_STATE_V1
                .acquire(owner_pid)
                .map(|token| token as isize)
                .unwrap_or_else(|error| -error.errno())
        }
        abi::syscall::OPAQUE_UART_RX_LEASE_V1_OP_READ => {
            let token = match parse_token(raw_token) {
                Ok(token) => token,
                Err(error) => return error,
            };
            let len = match usize::try_from(raw_len) {
                Ok(len) if len <= abi::syscall::OPAQUE_UART_RX_LEASE_V1_MAX_READ_LEN => len,
                _ => return -abi::errno::EINVAL,
            };
            if len == 0 {
                return UART_RX_LEASE_STATE_V1
                    .begin_exact_read(owner_pid, token)
                    .map(|_| 0)
                    .unwrap_or_else(|error| -error.errno());
            }
            if output_uva == 0 {
                return -abi::errno::EINVAL;
            }
            let output = match prepare_user_write_range(output_uva, len) {
                Ok(output) => output,
                Err(()) => return -abi::errno::EFAULT,
            };
            let mut bytes = Vec::new();
            if bytes.try_reserve_exact(len).is_err() {
                return -abi::errno::ENOMEM;
            }
            let _read = match UART_RX_LEASE_STATE_V1.begin_exact_read(owner_pid, token) {
                Ok(read) => read,
                Err(error) => return -error.errno(),
            };
            while bytes.len() < len {
                let Some(byte) = uart_read_byte() else {
                    break;
                };
                bytes.push(byte);
            }
            if bytes.is_empty() {
                return -abi::errno::EAGAIN;
            }
            let read_len = bytes.len();
            let copy_result = output.copy_prefix(bytes.as_slice());
            volatile_zeroize_uart_bytes_v1(bytes.as_mut_slice());
            if copy_result.is_err() {
                return -abi::errno::EFAULT;
            }
            read_len as isize
        }
        abi::syscall::OPAQUE_UART_RX_LEASE_V1_OP_RELEASE => {
            if output_uva != 0 || raw_len != 0 {
                return -abi::errno::EINVAL;
            }
            let token = match parse_token(raw_token) {
                Ok(token) => token,
                Err(error) => return error,
            };
            UART_RX_LEASE_STATE_V1
                .release(owner_pid, token)
                .map(|()| 0)
                .unwrap_or_else(|error| -error.errno())
        }
        _ => -abi::errno::EINVAL,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const OWNER_GENERATION_7: u32 = (7 << abi::proc::PID_INDEX_BITS_V1) | 6;
    const OWNER_GENERATION_8: u32 = (8 << abi::proc::PID_INDEX_BITS_V1) | 6;

    #[test]
    fn acquire_exact_read_and_release_form_one_nonreplayable_cycle() {
        let state = OpaqueUartRxLeaseStateV1::new();
        let token = state.acquire(OWNER_GENERATION_7).expect("acquire");
        {
            let _read = state
                .begin_exact_read(OWNER_GENERATION_7, token)
                .expect("exact read");
            assert_eq!(
                state.release(OWNER_GENERATION_7, token),
                Err(OpaqueUartRxLeaseErrorV1::Busy)
            );
        }
        state.release(OWNER_GENERATION_7, token).expect("release");
        assert_eq!(
            state.begin_exact_read(OWNER_GENERATION_7, token).err(),
            Some(OpaqueUartRxLeaseErrorV1::Stale)
        );
        assert_eq!(
            state.release(OWNER_GENERATION_7, token),
            Err(OpaqueUartRxLeaseErrorV1::Stale)
        );
    }

    #[test]
    fn wrong_generation_and_wrong_token_cannot_read_or_release() {
        let state = OpaqueUartRxLeaseStateV1::new();
        let token = state.acquire(OWNER_GENERATION_7).expect("acquire");
        assert_eq!(
            state.begin_exact_read(OWNER_GENERATION_8, token).err(),
            Some(OpaqueUartRxLeaseErrorV1::Stale)
        );
        assert_eq!(
            state.release(OWNER_GENERATION_8, token),
            Err(OpaqueUartRxLeaseErrorV1::Stale)
        );
        assert_eq!(
            state.begin_exact_read(OWNER_GENERATION_7, token + 1).err(),
            Some(OpaqueUartRxLeaseErrorV1::Stale)
        );
        assert_eq!(
            state.release(OWNER_GENERATION_7, token + 1),
            Err(OpaqueUartRxLeaseErrorV1::Stale)
        );
    }

    #[test]
    fn lease_and_legacy_poll_or_sys_read_are_mutually_exclusive() {
        let state = OpaqueUartRxLeaseStateV1::new();
        {
            let _legacy_drain = state.begin_legacy_read().expect("legacy drain");
            assert_eq!(
                state.acquire(OWNER_GENERATION_7),
                Err(OpaqueUartRxLeaseErrorV1::Busy)
            );
        }
        let token = state.acquire(OWNER_GENERATION_7).expect("acquire");
        assert_eq!(
            state.begin_legacy_read().err(),
            Some(OpaqueUartRxLeaseErrorV1::Busy)
        );
        state.release(OWNER_GENERATION_7, token).expect("release");
        let _legacy_drain = state.begin_legacy_read().expect("legacy restored");
    }

    #[test]
    fn token_allocator_never_wraps_into_a_replayable_identity() {
        let state = OpaqueUartRxLeaseStateV1::with_next_token(RX_LEASE_TOKEN_MAX_V1);
        let token = state.acquire(OWNER_GENERATION_7).expect("last token");
        assert_eq!(token, RX_LEASE_TOKEN_MAX_V1);
        state
            .release(OWNER_GENERATION_7, token)
            .expect("last release");
        assert_eq!(
            state.acquire(OWNER_GENERATION_7),
            Err(OpaqueUartRxLeaseErrorV1::Exhausted)
        );
    }
}
