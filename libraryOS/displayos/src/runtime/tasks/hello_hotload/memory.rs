//! Process-lifetime custody for the fixed hello-hotload input allocation. No lock crosses
//! a syscall; failures retain allocation results, even invalid claim outputs.
extern crate alloc;
use abi::capability::{ClaimDispositionV1, ClaimReceiptV1};
use abi::syscall::UnmappedRamModeV1;
use alloc::{sync::Arc, vec::Vec};
use libos_common::hello_hotload as wire;
use sha2::{Digest, Sha256};
use spin::Mutex;

struct Custody {
    allocation_result: Option<isize>,
    claims: Vec<ClaimReceiptV1>,
    observations: Vec<Option<isize>>,
    mappings: Vec<Option<isize>>,
}
#[cfg(target_os = "none")]
static OWNED: Mutex<Option<Arc<Mutex<Custody>>>> = Mutex::new(None);
pub(super) struct InputCustody {
    _inner: Arc<Mutex<Custody>>,
}

fn prepare_with(
    global: &Mutex<Option<Arc<Mutex<Custody>>>>,
    request_digest: [u8; 32],
    owner: u32,
    allocate: impl FnOnce(usize, UnmappedRamModeV1) -> isize,
    mut claim: impl FnMut(u32, u32, &mut ClaimReceiptV1) -> isize,
    mut map: impl FnMut(&abi::capability::CapToken, u64) -> isize,
) -> Result<(InputCustody, wire::MailboxReady), (u32, i64)> {
    if owner != libos_common::spawn_policy::DISPLAYOS_PID {
        return Err((20, owner as i64));
    }
    let custody = {
        let mut global = global.lock();
        if global.is_some() {
            return Err((20, 0));
        }
        let mut claims = Vec::new();
        let mut observations = Vec::new();
        let mut mappings = Vec::new();
        claims
            .try_reserve_exact(wire::MAILBOX_PAGES)
            .map_err(|_| (20, 1))?;
        observations
            .try_reserve_exact(wire::MAILBOX_PAGES)
            .map_err(|_| (20, 2))?;
        mappings
            .try_reserve_exact(wire::MAILBOX_PAGES)
            .map_err(|_| (20, 3))?;
        claims.resize(wire::MAILBOX_PAGES, ClaimReceiptV1::default());
        observations.resize(wire::MAILBOX_PAGES, None);
        mappings.resize(wire::MAILBOX_PAGES, None);
        let custody = Arc::new(Mutex::new(Custody {
            allocation_result: None,
            claims,
            observations,
            mappings,
        }));
        *global = Some(custody.clone());
        custody
    };
    let mode = UnmappedRamModeV1::SharedData;
    let result = allocate(wire::MAILBOX_PAGES, mode);
    custody.lock().allocation_result = Some(result);
    let first = u32::try_from(result)
        .ok()
        .filter(|first| {
            *first != 0
                && *first >> 28 == 0
                && first
                    .checked_add(wire::MAILBOX_PAGES as u32 - 1)
                    .is_some_and(|last| last >> 28 == 0)
        })
        .ok_or((21, result as i64))?;
    let mut digest = Sha256::new();
    digest.update(b"kagiroi.hello_hotload.owned_input_claims.v1\0");
    digest.update(owner.to_le_bytes());
    digest.update(request_digest);
    for index in 0..wire::MAILBOX_PAGES {
        let mut receipt = ClaimReceiptV1::default();
        let observed = claim(first + index as u32, mode.rights(), &mut receipt);
        {
            let mut state = custody.lock();
            state.claims[index] = receipt;
            state.observations[index] = Some(observed);
        }
        if observed != 0
            || receipt.validate() != Ok(ClaimDispositionV1::AlreadyOwnedByCaller)
            || receipt.capability.res_id != first + index as u32
            || receipt.capability.rights != mode.rights()
        {
            return Err((22, observed as i64));
        }
        // MACs remain private; the mapper validates actual resident authority.
        digest.update(receipt.version.to_le_bytes());
        digest.update(receipt.disposition.to_le_bytes());
        digest.update(receipt.capability.res_id.to_le_bytes());
        digest.update(receipt.capability.rights.to_le_bytes());
        let mapped = map(&receipt.capability, wire::MAILBOX_UVA + index as u64 * 4096);
        custody.lock().mappings[index] = Some(mapped);
        if mapped != 0 {
            return Err((23, mapped as i64));
        }
    }
    let ready = wire::MailboxReady {
        version: 1,
        flags: 0,
        request_digest,
        owner_pid: owner,
        page_count: wire::MAILBOX_PAGES as u32,
        start_va: wire::MAILBOX_UVA,
        physical_base: u64::from(first) << 12,
        first_resource: first,
        rights: mode.rights(),
        claims_digest: digest.finalize().into(),
    };
    if !ready.valid(&request_digest, owner) {
        return Err((24, 0));
    }
    Ok((InputCustody { _inner: custody }, ready))
}

#[cfg(target_os = "none")]
pub(super) fn prepare(
    request: [u8; 32],
    owner: u32,
) -> Result<(InputCustody, wire::MailboxReady), (u32, i64)> {
    prepare_with(
        &OWNED,
        request,
        owner,
        |count, mode| unsafe {
            kagiroi_rt::sys::raw_syscall3(
                abi::syscall::SYS_EXO_ALLOC_UNMAPPED_RAM_V1,
                count,
                mode as usize,
                0,
            )
        },
        |resource, rights, out| unsafe {
            kagiroi_rt::sys::raw_syscall3(
                abi::syscall::SYS_EXO_CLAIM,
                resource as usize,
                rights as usize,
                out as *mut ClaimReceiptV1 as usize,
            )
        },
        |cap, va| {
            let result = unsafe {
                kagiroi_rt::sys::raw_syscall6(kagiroi_rt::sys::Syscall6Args::new(
                    abi::syscall::SYS_EXO_PAGE_MAP,
                    0,
                    cap as *const _ as usize,
                    va as usize,
                    3,
                    0,
                    0,
                ))
            };
            if result == 0 {
                unsafe { core::ptr::write_bytes(va as *mut u8, 0, 4096) };
            }
            result
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;
    fn claim(resource: u32, rights: u32, out: &mut ClaimReceiptV1) -> isize {
        *out = ClaimReceiptV1::new(
            abi::capability::CapToken {
                res_id: resource,
                rights,
                mac: 9,
            },
            ClaimDispositionV1::AlreadyOwnedByCaller,
        );
        0
    }
    #[test]
    fn one_allocation_owns_every_page_and_failed_mapping_cannot_retry_or_forget() {
        for fail in [false, true] {
            let global = Mutex::new(None);
            let allocations = Cell::new(0);
            let maps = Cell::new(0);
            let allocate = |count, mode| {
                assert_eq!(count, wire::MAILBOX_PAGES);
                assert_eq!(mode, UnmappedRamModeV1::SharedData);
                allocations.set(allocations.get() + 1);
                0x50000
            };
            let result = prepare_with(
                &global,
                [7; 32],
                libos_common::spawn_policy::DISPLAYOS_PID,
                allocate,
                claim,
                |_, va| {
                    assert_eq!(va, wire::MAILBOX_UVA + maps.get() * 4096);
                    maps.set(maps.get() + 1);
                    if fail && maps.get() == 3 { -16 } else { 0 }
                },
            );
            assert_eq!(result.is_ok(), !fail);
            assert_eq!(allocations.get(), 1);
            assert!(
                prepare_with(
                    &global,
                    [7; 32],
                    libos_common::spawn_policy::DISPLAYOS_PID,
                    allocate,
                    claim,
                    |_, _| panic!("no remap")
                )
                .is_err()
            );
            assert_eq!(allocations.get(), 1);
            let retained = global.lock().as_ref().unwrap().clone();
            let retained = retained.lock();
            assert_eq!(retained.allocation_result, Some(0x50000));
            assert!(retained.observations[0].is_some());
            if fail {
                assert_eq!(retained.mappings[2], Some(-16));
                assert_eq!(retained.mappings[3], None);
            }
        }
    }
}
