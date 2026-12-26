//! Exact returned packet/frontier, diagnostic only. No retry or admission.
use super::*;
use libos_common::input_create_diagnostic::{Detail, Frontier, Record, ReturnKind};

#[derive(Clone, Copy)]
struct Attempt {
    pid: u32,
    seq: u64,
    frontier: Frontier,
    error: u32,
    finished: bool,
    detail: Detail,
}
impl Attempt {
    fn note(&mut self, detail: Detail) {
        if !self.finished && self.error == 0 {
            self.detail = detail;
        }
    }
    fn fail(&mut self, error: libos_common::Error) {
        if !self.finished && self.error == 0 {
            self.error = error as u32 + 1;
        }
    }
}
static ATTEMPT: spin::Mutex<Option<Attempt>> = spin::Mutex::new(None);

pub(super) fn begin(pid: u32, seq: u64) {
    let display = cfg!(feature = "input-bootstrap-export")
        && pid == libos_common::spawn_policy::DISPLAYOS_PID;
    let peripheral = !cfg!(test)
        && matches!(
            pid,
            libos_common::spawn_policy::STORAGEOS_PID | libos_common::spawn_policy::NETWORKOS_PID
        );
    if !display && !peripheral {
        return;
    }
    let mut state = ATTEMPT.lock();
    if state.is_none() {
        *state = Some(Attempt {
            pid,
            seq,
            frontier: Frontier::NativeAttempt,
            error: 0,
            finished: false,
            detail: Detail::default(),
        });
    }
}

pub(super) fn mark(seq: u64, frontier: Frontier) {
    if let Some(a) = ATTEMPT.lock().as_mut() {
        if a.seq == seq && !a.finished && a.error == 0 {
            a.frontier = frontier;
            a.detail = Detail::default();
        }
    }
}

pub(super) fn failed(seq: u64, error: libos_common::Error) {
    if let Some(a) = ATTEMPT.lock().as_mut() {
        if a.seq == seq {
            a.fail(error);
        }
    }
}

pub(crate) fn note(pid: u32, detail: Detail) {
    if let Some(a) = ATTEMPT.lock().as_mut().filter(|a| a.pid == pid) {
        a.note(detail);
    }
}

fn prepared_detail(pid: u32, root: &libos_common::cap::Capability, status: isize) -> Detail {
    Detail {
        kind: ReturnKind::KernelStatus,
        operation: abi::syscall::SYS_EXO_INITIAL_IMAGE_PREPARED as u32,
        resource: root.res_id,
        rights: root.rights,
        status: status as i64,
        selector: u64::from(pid),
        descriptor: None,
    }
}

pub(super) fn note_prepared(pid: u32, root: &libos_common::cap::Capability, status: isize) {
    note(pid, prepared_detail(pid, root, status));
}

pub(crate) fn note_mmio(
    pid: u32,
    op: &crate::iommu_bootstrap::EndpointProjectionOperation,
    outcome: &crate::iommu_bootstrap::EndpointProjectionOutcome,
) {
    use crate::iommu_bootstrap::EndpointProjectionOperation as O;
    let (operation, resource, rights, selector) = match op {
        O::Project(r) => (
            abi::endpoint_mmio::PROJECT,
            r.endpoint.res_id,
            r.permissions,
            r.target_va,
        ),
        O::Query(r) => (
            abi::endpoint_mmio::QUERY_TARGET,
            r.endpoint.res_id,
            0,
            r.virtual_start,
        ),
        O::Unproject(r) => (
            abi::endpoint_mmio::UNPROJECT,
            r.endpoint.res_id,
            0,
            r.generation,
        ),
    };
    let d = &outcome.descriptor;
    // Explicit ABI encoding retains even a malformed descriptor for diagnosis.
    let mut b = [0; 64];
    b[0..2].copy_from_slice(&d.version.to_le_bytes());
    b[2..4].copy_from_slice(&d.size.to_le_bytes());
    b[4..8].copy_from_slice(&d.flags.to_le_bytes());
    b[8..16].copy_from_slice(&d.generation.to_le_bytes());
    b[16..20].copy_from_slice(&d.endpoint_resource.to_le_bytes());
    b[20..24].copy_from_slice(&d.endpoint.to_le_bytes());
    b[24..32].copy_from_slice(&d.virtual_start.to_le_bytes());
    b[32..40].copy_from_slice(&d.byte_len.to_le_bytes());
    b[40..44].copy_from_slice(&d.permissions.to_le_bytes());
    b[44..48].copy_from_slice(&d.page_count.to_le_bytes());
    b[48..56].copy_from_slice(&d.endpoint_incarnation.to_le_bytes());
    b[56..64].copy_from_slice(&d.address_space_incarnation.to_le_bytes());
    note(
        pid,
        Detail {
            kind: ReturnKind::KernelStatus,
            operation: operation as u32,
            resource,
            rights,
            status: outcome.status as i64,
            selector,
            descriptor: Some(b),
        },
    );
}

pub(crate) fn step<T>(
    target_pid: Option<u32>,
    frontier: Frontier,
    op: impl FnOnce() -> libos_common::Result<T>,
) -> libos_common::Result<T> {
    let seq = ATTEMPT
        .lock()
        .as_ref()
        .filter(|a| target_pid == Some(a.pid))
        .map(|a| a.seq);
    if let Some(seq) = seq {
        mark(seq, frontier);
    }
    let result = op();
    if let (Some(seq), Err(error)) = (seq, result.as_ref()) {
        failed(seq, *error);
    }
    result
}

pub(super) fn finish(seq: u64, packet: Option<&SpawnResponsePacket>) -> Option<(Frontier, u32)> {
    let a = {
        let mut state = ATTEMPT.lock();
        let Some(a) = state.as_mut().filter(|a| a.seq == seq && !a.finished) else {
            return None;
        };
        if matches!(
            a.pid,
            libos_common::spawn_policy::STORAGEOS_PID | libos_common::spawn_policy::NETWORKOS_PID
        ) {
            let stage = (a.frontier, a.error);
            *state = None;
            return Some(stage);
        }
        a.finished = true;
        *a
    };
    let record = Record {
        export_generation: 0,
        export_identity: Digest256::zero(),
        target_pid: a.pid,
        request_sequence: a.seq,
        frontier: a.frontier,
        error: a.error,
        detail: a.detail,
        response: packet.map(|p| {
            (
                p.payload,
                p.owner_flags,
                p.deferred_endpoint_bound.is_some(),
            )
        }),
    };
    crate::iommu_bootstrap::publish_create_diagnostic(record);
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn prepared_raw_busy_survives_libos_translation_and_unknown_cleanup() {
        let root = libos_common::cap::Capability {
            res_id: 0x1000_0002,
            rights: 3,
            mac: 7,
        };
        let detail = prepared_detail(2, &root, -abi::errno::EBUSY);
        assert_eq!(detail.kind, ReturnKind::KernelStatus);
        assert_eq!(
            detail.operation,
            abi::syscall::SYS_EXO_INITIAL_IMAGE_PREPARED as u32
        );
        assert_eq!(detail.resource, 0x1000_0002);
        assert_eq!(detail.status, -abi::errno::EBUSY as i64);
        assert_eq!(detail.selector, 2);
        let mut a = Attempt {
            pid: 2,
            seq: 3,
            frontier: Frontier::MarkPrepared,
            error: 0,
            finished: false,
            detail: Detail::default(),
        };
        a.note(detail);
        a.fail(libos_common::Error::IOError);
        a.note(Detail::default());
        a.fail(libos_common::Error::PermissionDenied);
        assert_eq!(a.frontier, Frontier::MarkPrepared);
        assert_eq!(a.error, 5);
        assert_eq!(a.detail, detail);
    }

    #[test]
    fn create_diagnostic_first_operation_error_survives_abort_and_finish() {
        let mut a = Attempt {
            pid: 2,
            seq: 3,
            frontier: Frontier::MmioPublication,
            error: 0,
            finished: false,
            detail: Detail::default(),
        };
        let original = Detail {
            kind: ReturnKind::KernelStatus,
            operation: 1,
            resource: 0xf0000001,
            status: -abi::errno::EPERM as i64,
            ..Default::default()
        };
        a.note(original);
        a.fail(libos_common::Error::PermissionDenied);
        a.note(Detail {
            kind: ReturnKind::LibosError,
            status: 5,
            ..Default::default()
        });
        a.fail(libos_common::Error::IOError);
        assert_eq!(a.error, 2);
        assert_eq!(a.detail, original);
        a.finished = true;
        a.note(Detail::default());
        assert_eq!(a.detail, original);
    }
}
