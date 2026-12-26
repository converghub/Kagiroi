//! Map the complete DiagnosticsOS consumer window, including the hotload page.
//! The single-page interface collapses pre-mutation contention into EPERM.
//! AArch64 PT_COMMIT distinguishes an unapplied busy transaction from denial.
use abi::maptx::{
    MAPTX_FAILED_INDEX_NONE, MAPTX_OP_MAP, MAPTX_RESULT_VERSION_V1, MAPTX_VERSION_V1,
    MapTxHeaderV1, MapTxOpV1, MapTxRejectReasonV1, MapTxResultV1,
};
use libos_common::cap::{Capability, Perm};
use libos_common::telemetry_ring::{
    TELEMETRY_RING_BASE_UVA, TELEMETRY_RING_PAGE_COUNT as PAGES, TELEMETRY_RING_PAGE_SIZE,
    TELEMETRY_RING_RIGHTS_BITS,
};
use libos_common::{Error, Result};

const ATTEMPTS: usize = 4;

#[repr(C)]
#[derive(Debug, PartialEq, Eq)]
struct RingMap {
    header: MapTxHeaderV1,
    ops: [MapTxOpV1; PAGES],
}

const _: () =
    assert!(size_of::<RingMap>() == size_of::<MapTxHeaderV1>() + PAGES * size_of::<MapTxOpV1>());

impl RingMap {
    fn new(caps: &[Capability; PAGES]) -> Result<Self> {
        let mut ops = [MapTxOpV1::default(); PAGES];
        for (i, cap) in caps.iter().enumerate() {
            if cap.rights != TELEMETRY_RING_RIGHTS_BITS
                || cap.res_id >> 28 != 0
                || caps[..i].iter().any(|old| old.res_id == cap.res_id)
            {
                return Err(Error::InvalidArgument);
            }
            ops[i] = MapTxOpV1 {
                kind: MAPTX_OP_MAP,
                flags: 0,
                perm: (Perm::R | Perm::W).bits(),
                vaddr: (TELEMETRY_RING_BASE_UVA + i * TELEMETRY_RING_PAGE_SIZE) as u64,
                cap_res_id: cap.res_id,
                cap_rights: cap.rights,
                cap_mac: cap.mac,
            };
        }
        Ok(Self {
            header: MapTxHeaderV1 {
                version: MAPTX_VERSION_V1,
                flags: 0,
                op_count: PAGES as u32,
                reserved0: 0,
            },
            ops,
        })
    }

    fn commit(
        &self,
        mut invoke: impl FnMut(&Self, &mut MapTxResultV1) -> isize,
        mut pause: impl FnMut() -> Result<()>,
    ) -> Result<()> {
        use abi::errno::{EACCES, EBUSY, EINVAL, EPERM};
        for attempt in 1..=ATTEMPTS {
            let mut result = MapTxResultV1::default();
            let rc = invoke(self, &mut result);
            let typed = result.version == MAPTX_RESULT_VERSION_V1 && result.flags == 0;
            if rc == 0
                && typed
                && result.failed_index == MAPTX_FAILED_INDEX_NONE
                && result.reason == MapTxRejectReasonV1::Ok as u32
            {
                return Ok(());
            }
            // Busy before admission leaves output untouched. Once admitted, a
            // rejected operation has an index and completed transaction rollback.
            // Never retry a failed copyout, an ambiguous success or EPERM.
            if rc != -EBUSY {
                return Err(if rc == -EPERM || rc == -EACCES {
                    Error::PermissionDenied
                } else if rc == -EINVAL {
                    Error::InvalidArgument
                } else {
                    Error::IOError
                });
            }
            if result != MapTxResultV1::default()
                && !(typed
                    && result.failed_index < PAGES as u32
                    && result.reason == MapTxRejectReasonV1::Busy as u32)
            {
                return Err(Error::IOError);
            }
            if attempt < ATTEMPTS {
                pause()?;
            }
        }
        Err(Error::WouldBlock)
    }
}

#[cfg(all(target_arch = "aarch64", target_os = "none"))]
pub(super) fn install(caps: &[Capability; PAGES]) -> Result<()> {
    RingMap::new(caps)?.commit(
        |request, result| {
            // SAFETY: PT_COMMIT copies the initialized, contiguous request
            // and writes one disjoint caller-owned result before returning.
            unsafe {
                kagiroi_rt::sys::raw_syscall6(kagiroi_rt::sys::Syscall6Args::new(
                    abi::syscall::SYS_EXO_PT_COMMIT,
                    request as *const _ as usize,
                    size_of::<RingMap>(),
                    result as *mut _ as usize,
                    size_of::<MapTxResultV1>(),
                    0,
                    0,
                ))
            }
        },
        || {
            kagiroi_rt::wait::try_wait_completion_timeout(
                abi::waitset::WaitSetFlags::TIMER0,
                Some(1),
            )
            .map(|_| ())
            .map_err(|_| Error::WouldBlock)
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use abi::errno::{EACCES, EBUSY, EINVAL, EPERM};

    fn caps() -> [Capability; PAGES] {
        core::array::from_fn(|i| Capability {
            res_id: 123 + i as u32 * 2,
            rights: TELEMETRY_RING_RIGHTS_BITS,
            mac: 300 + i as u64,
        })
    }

    fn success() -> MapTxResultV1 {
        MapTxResultV1 {
            version: MAPTX_RESULT_VERSION_V1,
            failed_index: MAPTX_FAILED_INDEX_NONE,
            flags: 0,
            reason: MapTxRejectReasonV1::Ok as u32,
        }
    }

    #[test]
    fn retries_same_exact_complete_map_only_on_busy() {
        let pages = caps();
        let request = RingMap::new(&pages).unwrap();
        assert_eq!(request.header.op_count as usize, PAGES);
        for (i, op) in request.ops.iter().enumerate() {
            assert_eq!(op.kind, MAPTX_OP_MAP);
            assert_eq!(op.perm, 3);
            assert_eq!(op.vaddr, (TELEMETRY_RING_BASE_UVA + 4096 * i) as u64);
            let Capability {
                res_id,
                rights,
                mac,
            } = pages[i];
            assert_eq!(op.cap_res_id, res_id);
            assert_eq!(op.cap_rights, rights);
            assert_eq!(op.cap_mac, mac);
        }
        let (mut calls, mut waits) = (0, 0);
        request
            .commit(
                |batch, result| {
                    assert_eq!(batch, &request);
                    assert_eq!(*result, MapTxResultV1::default());
                    calls += 1;
                    match calls {
                        1 => -EBUSY,
                        2 => {
                            *result = MapTxResultV1 {
                                failed_index: (PAGES - 1) as u32,
                                reason: MapTxRejectReasonV1::Busy as u32,
                                ..success()
                            };
                            -EBUSY
                        }
                        _ => {
                            *result = success();
                            0
                        }
                    }
                },
                || {
                    waits += 1;
                    Ok(())
                },
            )
            .unwrap();
        assert_eq!((calls, waits), (3, 2));
    }

    #[test]
    fn no_retry_on_denial_or_uncertain_receipt() {
        for (rc, receipt, error) in [
            (-EPERM, MapTxResultV1::default(), Error::PermissionDenied),
            (-EACCES, MapTxResultV1::default(), Error::PermissionDenied),
            (-EINVAL, MapTxResultV1::default(), Error::InvalidArgument),
            (0, MapTxResultV1::default(), Error::IOError),
            (
                0,
                MapTxResultV1 {
                    flags: 1,
                    ..success()
                },
                Error::IOError,
            ),
            (-EBUSY, success(), Error::IOError),
            (
                -EBUSY,
                MapTxResultV1 {
                    failed_index: 0,
                    reason: MapTxRejectReasonV1::InvalidCap as u32,
                    ..success()
                },
                Error::IOError,
            ),
            (
                -EBUSY,
                MapTxResultV1 {
                    failed_index: PAGES as u32,
                    reason: MapTxRejectReasonV1::Busy as u32,
                    ..success()
                },
                Error::IOError,
            ),
        ] {
            assert_eq!(
                RingMap::new(&caps()).unwrap().commit(
                    |_, out| {
                        *out = receipt;
                        rc
                    },
                    || panic!("unexpected retry")
                ),
                Err(error)
            );
        }
    }

    #[test]
    fn permanent_contention_is_bounded_and_bad_inputs_never_reach_commit() {
        let mut waits = 0;
        let request = RingMap::new(&caps()).unwrap();
        assert_eq!(
            request.commit(
                |_, _| -EBUSY,
                || {
                    waits += 1;
                    Ok(())
                }
            ),
            Err(Error::WouldBlock)
        );
        assert_eq!(waits, ATTEMPTS - 1);
        assert_eq!(
            request.commit(|_, _| -EBUSY, || Err(Error::IOError)),
            Err(Error::IOError)
        );
        let mut pages = caps();
        pages[2] = pages[1];
        assert_eq!(RingMap::new(&pages), Err(Error::InvalidArgument));
        pages = caps();
        pages[1].rights ^= 4;
        assert_eq!(RingMap::new(&pages), Err(Error::InvalidArgument));
        pages = caps();
        pages[0].res_id |= 3 << 28;
        assert_eq!(RingMap::new(&pages), Err(Error::InvalidArgument));
    }
}
