//! Exact GPU KEX diagnostics, including actual ARM and mapped command data.
//! Request modes and observations mint no acceptance or DMA authority.
use abi::spawn::SpawnResponseV2;
#[path = "gpu_probe/parent_state.rs"]
mod parent_state;
use libos_common::virtio::gpu_probe::{
    control::{CLOSE, ControlV1, PREPARE, ReadyV1},
    stage::ClosedObservationV1,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u32)]
enum FailureReason {
    Progress = 1,
    SpawnEnqueue = 2,
    SpawnLost = 3,
    SpawnResponse = 4,
    LateResponse = 5,
    Control = 6,
    Output = 7,
    ChildExit = 8,
    Deadline = 9,
    EvidenceEmission = 10,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Failure {
    reason: FailureReason,
    detail: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ControlState {
    Unsent,
    Pending { trace: u64 },
    Complete { trace: u64, seq: u64 },
}
struct Observation {
    mode: abi::gpu_arm::Mode,
    armed: Option<abi::gpu_arm::Observation>,
    dma: Option<libos_common::virtio::gpu_probe::completion::CompletionV1>,
    scanout: Option<libos_common::virtio::gpu_probe::scanout::ScanoutV3>,
    negative_attempt: Option<libos_common::virtio::gpu_probe::observation::NegativeAttempt>,
    fault: Option<libos_common::virtio::gpu_probe::observation::FaultObserved>,
    isolation: Option<libos_common::virtio::gpu_probe::observation::IsolationClosed>,
    trace: u64,
    seq: u64,
    pid: u32,
    image: [u8; 32],
    bytes: [u8; 608],
    len: usize,
    exit: Option<i32>,
    failure: Option<Failure>,
    dispatched: bool,
    controls: [ControlState; 4],
    progress: Option<abi::gpu_progress::ProgressV1>,
    retirement: Option<abi::gpu_progress::ProgressV1>,
}
impl Observation {
    fn new(trace: u64, image: [u8; 32], mode: abi::gpu_arm::Mode) -> Self {
        Self {
            mode,
            armed: None,
            dma: None,
            scanout: None,
            negative_attempt: None,
            fault: None,
            isolation: None,
            trace,
            seq: 0,
            pid: 0,
            image,
            bytes: [0; 608],
            len: 0,
            exit: None,
            failure: None,
            dispatched: false,
            controls: [ControlState::Unsent; 4],
            progress: None,
            retirement: None,
        }
    }
    fn close_index(&self) -> usize {
        if self.mode == abi::gpu_arm::Mode::NegativeFaultClose {
            3
        } else if self.mode.has_arm() {
            2
        } else {
            1
        }
    }
    fn control_count(&self) -> usize {
        self.close_index() + 1
    }
    fn accept_armed(&mut self, value: abi::gpu_arm::Observation) -> bool {
        let correlated = match self.controls[1] {
            ControlState::Pending { trace } => trace == value.arm_trace,
            ControlState::Complete { trace, seq } => {
                trace == value.arm_trace && seq == value.arm_seq
            }
            _ => false,
        };
        if self.failed()
            || !self.mode.has_arm()
            || self.armed.is_some()
            || !value.canonical()
            || !correlated
            || value.pid != self.pid
            || value.spawn_trace != self.trace
            || value.spawn_seq != self.seq
            || value.image != self.image
            || ReadyV1::decode(&self.bytes[..128]).is_none_or(|r| {
                r.projection_generation != value.projection_generation
                    || r.endpoint != value.endpoint
            })
        {
            self.invalidate(FailureReason::Control, 4);
            return false;
        }
        if self
            .dma
            .is_some_and(|d| d.nonce != value.nonce || d.projection != value.projection_generation)
        {
            self.invalidate(FailureReason::Output, 8);
            return false;
        }
        self.armed = Some(value);
        true
    }
    fn accept_dma_if_complete(&mut self) {
        use libos_common::virtio::gpu_probe::completion::{BYTE_LEN, CompletionV1};
        if !self.mode.has_mapped_command() || self.dma.is_some() || self.len < 128 + BYTE_LEN {
            return;
        }
        let value = CompletionV1::decode(&self.bytes[128..128 + BYTE_LEN]);
        let correlated = value.as_ref().is_some_and(|v| {
            v.pid == self.pid
                && v.trace == self.trace
                && v.seq == self.seq
                && v.image == self.image
                && v.fence == self.seq
                && matches!(
                    self.controls[1],
                    ControlState::Pending { .. } | ControlState::Complete { .. }
                )
                && self.armed.is_none_or(|arm| {
                    arm.nonce == v.nonce && arm.projection_generation == v.projection
                })
                && ReadyV1::decode(&self.bytes[..128])
                    .is_some_and(|r| r.ram_mapping_generation == v.mapping_generation)
        });
        if !correlated {
            self.invalidate(FailureReason::Output, 8);
            return;
        }
        self.dma = value;
    }
    fn closed_offset(&self) -> usize {
        if self.mode == abi::gpu_arm::Mode::NegativeFaultClose {
            192
        } else if self.mode.has_scanout() {
            544
        } else if self.mode.has_mapped_command() {
            288
        } else {
            128
        }
    }
    fn accept_scanout_if_complete(&mut self) {
        use libos_common::virtio::gpu_probe::scanout::ScanoutV3;
        if !self.mode.has_scanout() || self.scanout.is_some() || self.len < 544 {
            return;
        }
        let v = ScanoutV3::decode(&self.bytes[288..544]);
        if !v.as_ref().is_some_and(|s| {
            s.mode == self.mode
                && s.pid == self.pid
                && s.trace == self.trace
                && s.seq == self.seq
                && self.dma.is_some_and(|d| {
                    d.nonce == s.nonce
                        && d.projection == s.projection
                        && d.mapping_generation == s.mapping
                })
        }) {
            self.invalidate(FailureReason::Output, 9);
            return;
        }
        self.scanout = v;
    }
    fn accept_fault(
        &mut self,
        v: libos_common::virtio::gpu_probe::observation::FaultObserved,
    ) -> bool {
        let correlated = match self.controls[2] {
            ControlState::Pending { trace } => trace == v.control_trace,
            ControlState::Complete { trace, seq } => {
                trace == v.control_trace && seq == v.control_seq
            }
            _ => false,
        };
        if self.failed()
            || self.mode != abi::gpu_arm::Mode::NegativeFaultClose
            || self.fault.is_some()
            || !v.canonical()
            || v.actual.expected_count != 2
            || !correlated
            || self.armed != Some(v.armed)
            || self.negative_attempt.as_ref().is_none_or(|a| {
                a.nonce != v.armed.nonce
                    || a.projection != v.armed.projection_generation
                    || a.guard != v.armed.guard_iova
            })
        {
            self.invalidate(FailureReason::Control, 5);
            return false;
        }
        self.fault = Some(v);
        true
    }
    fn accept_isolation(
        &mut self,
        v: libos_common::virtio::gpu_probe::observation::IsolationClosed,
    ) -> bool {
        let correlated = match self.controls[3] {
            ControlState::Pending { trace } => trace == v.control_trace,
            ControlState::Complete { trace, seq } => {
                trace == v.control_trace && seq == v.control_seq
            }
            _ => false,
        };
        let same = self.fault.as_ref().is_some_and(|f| v.matches_fault(f));
        if self.failed()
            || self.mode != abi::gpu_arm::Mode::NegativeFaultClose
            || self.isolation.is_some()
            || !v.canonical()
            || !correlated
            || !same
        {
            self.invalidate(FailureReason::Control, 6);
            return false;
        }
        self.isolation = Some(v);
        true
    }
    fn failed(&self) -> bool {
        self.failure.is_some()
    }
    fn invalidate(&mut self, reason: FailureReason, detail: u32) {
        self.failure.get_or_insert(Failure { reason, detail });
    }
    fn expire_incomplete(&mut self, now: u64, deadline: u64, cpu_emitted: bool) {
        if now >= deadline && (!cpu_emitted || self.retirement.is_none()) {
            self.invalidate(
                FailureReason::Deadline,
                now.saturating_sub(deadline).min(u64::from(u32::MAX)) as u32,
            );
        }
    }
    fn accept_progress(&mut self, value: abi::gpu_progress::ProgressV1) -> bool {
        if self.failed()
            || !value.canonical()
            || value.trace != self.trace
            || value.image != self.image
            || self.retirement.is_some()
            || (self.exit.is_some() && value.stage != abi::gpu_progress::PARENT_RETIRED)
            || (self.seq != 0
                && (self.seq != value.request_seq || (value.pid != 0 && value.pid != self.pid)))
            || (self.progress.is_none() && value.sample_seq > u64::from(value.loss) + 1)
            || self.progress.is_some_and(|old| !value.follows(&old))
        {
            self.invalidate(FailureReason::Progress, 0);
            return false;
        }
        self.progress = Some(value);
        if value.stage == abi::gpu_progress::PARENT_RETIRED {
            self.retirement = Some(value);
        }
        true
    }
    fn accept_spawn(&mut self, reply: SpawnResponseV2) {
        if self.seq != 0
            || self.progress.is_some_and(|p| {
                p.request_seq != reply.req_seq || (p.pid != 0 && p.pid != reply.pid)
            })
            || !valid_response(reply)
            || self.image == [0; 32]
            || !abi::spawn::spawn_trace_requires_stdout_sink_binding(self.trace)
        {
            self.invalidate(FailureReason::SpawnResponse, reply.status as u32);
            return;
        }
        self.pid = reply.pid;
        self.seq = reply.req_seq;
    }
    fn append(&mut self, bytes: &[u8]) {
        if self.failed()
            || self.pid == 0
            || self
                .len
                .checked_add(bytes.len())
                .is_none_or(|n| n > self.closed_offset() + 64)
        {
            self.invalidate(FailureReason::Output, bytes.len() as u32);
            return;
        }
        self.bytes[self.len..self.len + bytes.len()].copy_from_slice(bytes);
        self.len += bytes.len();
        use libos_common::virtio::gpu_probe::control::{
            PREPARE_FAILED_DETAIL_BASE, PreparationFailureV1,
        };
        if self.len >= 4 && self.bytes[..4] == PreparationFailureV1::MAGIC.to_le_bytes() {
            if self.len < PreparationFailureV1::BYTE_LEN {
                return;
            }
            let failure = PreparationFailureV1::decode(&self.bytes[..self.len]);
            match failure {
                Some(value)
                    if value.pid == self.pid
                        && value.spawn_trace == self.trace
                        && value.spawn_seq == self.seq
                        && value.image == self.image
                        && self.controls == [ControlState::Unsent; 4] =>
                {
                    self.invalidate(
                        FailureReason::Control,
                        PREPARE_FAILED_DETAIL_BASE | value.error as u32,
                    );
                }
                _ => self.invalidate(FailureReason::Output, self.len as u32),
            }
        }
        self.accept_dma_if_complete();
        self.accept_scanout_if_complete();
        if self.mode == abi::gpu_arm::Mode::NegativeFaultClose
            && self.len >= 192
            && self.negative_attempt.is_none()
        {
            let v = libos_common::virtio::gpu_probe::observation::NegativeAttempt::decode(
                &self.bytes[128..192],
            );
            if v.as_ref().is_none_or(|v| {
                v.pid != self.pid
                    || v.trace != self.trace
                    || v.seq != self.seq
                    || !matches!(
                        self.controls[1],
                        ControlState::Pending { .. } | ControlState::Complete { .. }
                    )
            }) {
                self.invalidate(FailureReason::Output, 10);
            } else {
                self.negative_attempt = v;
            }
        }
    }
    fn dispatch_candidate(&mut self) -> Option<u32> {
        if self.failed() || self.seq == 0 || self.dispatched || self.exit.is_some() {
            return None;
        }
        self.dispatched = true;
        Some(self.pid)
    }
    fn next_control(&mut self, empty: bool, loss: u32) -> Option<usize> {
        if loss != 0 {
            self.invalidate(FailureReason::Output, loss);
        }
        if self.failed() || !empty || self.exit.is_some() || self.len < 128 {
            return None;
        }
        let Some(ready) = ReadyV1::decode(&self.bytes[..128]) else {
            self.invalidate(FailureReason::Output, loss);
            return None;
        };
        if ready.pid != self.pid {
            self.invalidate(FailureReason::Output, loss);
            return None;
        }
        // The child cannot report CLOSED before the CLOSE request is published.
        if self.len != 128
            && self.controls[self.close_index()] == ControlState::Unsent
            && (!self.mode.has_mapped_command()
                && self.mode != abi::gpu_arm::Mode::NegativeFaultClose
                || self.len > self.closed_offset())
        {
            self.invalidate(FailureReason::Output, loss);
            return None;
        }
        if self.controls[0] == ControlState::Unsent {
            Some(0)
        } else if matches!(self.controls[0], ControlState::Complete { .. })
            && self.controls[1] == ControlState::Unsent
        {
            Some(1)
        } else if self.mode == abi::gpu_arm::Mode::NegativeFaultClose
            && self.armed.is_some()
            && self.negative_attempt.is_some()
            && matches!(self.controls[1], ControlState::Complete { .. })
            && self.controls[2] == ControlState::Unsent
        {
            Some(2)
        } else if self.mode == abi::gpu_arm::Mode::NegativeFaultClose
            && self.fault.is_some()
            && matches!(self.controls[2], ControlState::Complete { .. })
            && self.controls[3] == ControlState::Unsent
        {
            Some(3)
        } else if self.mode.has_arm()
            && self.mode != abi::gpu_arm::Mode::NegativeFaultClose
            && self.armed.is_some()
            && (!self.mode.has_mapped_command() || self.dma.is_some())
            && (!self.mode.has_scanout() || self.scanout.is_some())
            && matches!(self.controls[1], ControlState::Complete { .. })
            && self.controls[2] == ControlState::Unsent
        {
            Some(2)
        } else {
            None
        }
    }

    fn begin_control(&mut self, index: usize, trace: u64) -> Option<ControlV1> {
        if self.next_control(true, 0) != Some(index)
            || !abi::spawn::spawn_trace_requires_stdout_sink_binding(trace)
            || trace == self.trace
            || self.controls.iter().any(|c| matches!(c,
                ControlState::Pending { trace: t } | ControlState::Complete { trace: t, .. } if *t == trace))
        { self.invalidate(FailureReason::Control, index as u32); return None; }
        // Consume before enqueue. Unknown delivery never resets this state.
        self.controls[index] = ControlState::Pending { trace };
        Some(ControlV1 {
            operation: if index == 0 {
                PREPARE
            } else if index == 1 && self.mode.has_arm() {
                libos_common::virtio::gpu_probe::control::ARM
            } else if index == 2 && self.mode == abi::gpu_arm::Mode::NegativeFaultClose {
                libos_common::virtio::gpu_probe::control::FAULT_POLL
            } else {
                CLOSE
            },
            spawn_seq: self.seq,
            spawn_trace: self.trace,
            image_digest: self.image,
            ready: ReadyV1::decode(&self.bytes[..128])?,
        })
    }
    fn accept_control(&mut self, index: usize, trace: u64, reply: SpawnResponseV2) {
        let previous = if index == 0 {
            self.seq
        } else {
            match self.controls[index.saturating_sub(1).min(3)] {
                ControlState::Complete { seq, .. } => seq,
                _ => {
                    self.invalidate(FailureReason::Control, reply.status as u32);
                    return;
                }
            }
        };
        if index >= self.control_count()
            || self.controls[index] != (ControlState::Pending { trace })
            || !valid_response(reply)
            || reply.pid != self.pid
            || reply.req_seq <= previous
        {
            self.invalidate(FailureReason::Control, reply.status as u32);
            return;
        }
        if index == 1
            && self.mode.has_arm()
            && self
                .armed
                .is_some_and(|o| o.arm_trace != trace || o.arm_seq != reply.req_seq)
        {
            self.invalidate(FailureReason::Control, 4);
            return;
        }
        if self.mode == abi::gpu_arm::Mode::NegativeFaultClose
            && (index == 2
                && self
                    .fault
                    .as_ref()
                    .is_some_and(|v| v.control_trace != trace || v.control_seq != reply.req_seq)
                || index == 3
                    && self.isolation.as_ref().is_some_and(|v| {
                        v.control_trace != trace || v.control_seq != reply.req_seq
                    }))
        {
            self.invalidate(FailureReason::Control, 7);
            return;
        }
        self.controls[index] = ControlState::Complete {
            trace,
            seq: reply.req_seq,
        };
    }
    fn observe_exit(&mut self, status: i32) {
        if self.exit.replace(status).is_some() || status != 0 {
            self.invalidate(FailureReason::ChildExit, status as u32);
        }
    }
    /// 320-byte little-endian wire data, diagnostic flags=7 (all proof flags false).
    /// Success means child CPU closure observed, not parent RAM retirement or DMA.
    fn record(&self, empty: bool, loss: u32) -> Option<[u8; 320]> {
        if self.failed()
            || self.len != self.closed_offset() + 64
            || !empty
            || loss != 0
            || self.exit != Some(0)
        {
            return None;
        }
        let ready = ReadyV1::decode(&self.bytes[..128])?;
        let closed_offset = self.closed_offset();
        let closed = ClosedObservationV1::decode(&self.bytes[closed_offset..self.len])?;
        if ready.pid != self.pid
            || closed.pid != self.pid
            || closed.spawn_seq != self.seq
            || closed.spawn_trace != self.trace
            || closed.projection_generation != ready.projection_generation
        {
            return None;
        }
        let mut out = [0; 320];
        out[..4].copy_from_slice(&0x3146_5047u32.to_le_bytes());
        out[4..8].copy_from_slice(&[1, 0, 64, 1]);
        out[8..12].copy_from_slice(&7u32.to_le_bytes());
        out[12..16].copy_from_slice(&self.pid.to_le_bytes());
        out[16..24].copy_from_slice(&self.trace.to_le_bytes());
        out[24..32].copy_from_slice(&self.seq.to_le_bytes());
        out[32..64].copy_from_slice(&self.image);
        if self.mode.has_arm() && self.armed.is_none_or(|o| o.nonce != closed.nonce) {
            return None;
        }
        if self.mode.has_mapped_command()
            && (self.dma.is_none_or(|d| {
                d.nonce != closed.nonce
                    || d.projection != closed.projection_generation
                    || d.mapping_generation != ready.ram_mapping_generation
            }) || !matches!(self.controls[1], ControlState::Complete { .. }))
        {
            return None;
        }
        if self.mode.has_scanout() && self.scanout.is_none() {
            return None;
        }
        if self.mode == abi::gpu_arm::Mode::NegativeFaultClose
            && (self.fault.is_none() || self.isolation.is_none())
        {
            return None;
        }
        for (index, control) in [self.controls[0], self.controls[self.close_index()]]
            .iter()
            .enumerate()
        {
            let ControlState::Complete { trace, seq } = control else {
                return None;
            };
            let offset = 64 + index * 16;
            out[offset..offset + 8].copy_from_slice(&trace.to_le_bytes());
            out[offset + 8..offset + 16].copy_from_slice(&seq.to_le_bytes());
        }
        out[128..256].copy_from_slice(&self.bytes[..128]);
        out[256..].copy_from_slice(&self.bytes[closed_offset..self.len]);
        Some(out)
    }
}
fn valid_response(reply: SpawnResponseV2) -> bool {
    reply.status == abi::spawn::SPAWN_RESP_STATUS_OK
        && reply.reason == abi::spawn::SPAWN_REASON_NONE
        && reply.cap_count == 0
        && reply.req_seq != 0
        && abi::proc::is_dynamic_pid_v1(reply.pid)
}

#[cfg(target_os = "none")]
#[path = "gpu_probe/guest.rs"]
mod guest;
#[cfg(target_os = "none")]
pub(crate) use guest::{start, tick};

#[cfg(test)]
mod tests {
    use super::*;
    fn mapped_pending() -> (
        Observation,
        abi::gpu_arm::Observation,
        libos_common::virtio::gpu_probe::completion::CompletionV1,
    ) {
        let mut o = Observation::new(TRACE, [7; 32], abi::gpu_arm::Mode::MappedDmaClose);
        o.accept_spawn(reply(4));
        o.append(&ready().encode());
        o.begin_control(0, TRACE + 1).unwrap();
        o.accept_control(0, TRACE + 1, reply(5));
        o.begin_control(1, TRACE + 2).unwrap();
        let a = abi::gpu_arm::Observation {
            pid: PID,
            spawn_trace: TRACE,
            spawn_seq: 4,
            image: [7; 32],
            arm_trace: TRACE + 2,
            arm_seq: 6,
            nonce: closed().nonce,
            backend_incarnation: 1,
            projection_generation: 5,
            guard_iova: 0x1000,
            endpoint: 24,
        };
        let d = libos_common::virtio::gpu_probe::completion::CompletionV1 {
            pid: PID,
            trace: TRACE,
            seq: 4,
            image: [7; 32],
            nonce: a.nonce,
            projection: 5,
            mapping_generation: 9,
            fence: 4,
            used_index: 1,
            used_id: 0,
            used_len: 408,
            response_digest: [11; 32],
        };
        (o, a, d)
    }
    #[test]
    fn negative_registration_reply_or_child_attempt_alone_cannot_close() {
        use libos_common::virtio::gpu_probe::observation::{
            FaultObserved, IsolationClosed, NegativeAttempt,
        };
        use sha2::{Digest, Sha256};
        let (mut o, a, _) = mapped_pending();
        o.mode = abi::gpu_arm::Mode::NegativeFaultClose;
        assert!(o.accept_armed(a));
        o.accept_control(1, TRACE + 2, reply(6));
        let attempt = NegativeAttempt {
            pid: PID,
            trace: TRACE,
            seq: 4,
            nonce: a.nonce,
            projection: a.projection_generation,
            guard: a.guard_iova,
        };
        o.append(&attempt.encode());
        assert_eq!(o.next_control(true, 0), Some(2));
        assert_eq!(
            o.begin_control(2, TRACE + 3).unwrap().operation,
            libos_common::virtio::gpu_probe::control::FAULT_POLL
        );
        o.accept_control(2, TRACE + 3, reply(7));
        assert!(o.next_control(true, 0).is_none());
        let mut actual = abi::iommu_probe::Observation {
            version: abi::iommu_probe::VERSION,
            size: 176,
            flags: 7,
            phase: abi::iommu_probe::ARMED,
            window_state: abi::iommu_probe::WINDOW_PREFIX_COMPLETE,
            nonce: a.nonce,
            backend_incarnation: a.backend_incarnation,
            projection_generation: a.projection_generation,
            guard_iova: a.guard_iova,
            endpoint: a.endpoint,
            target_pid: PID,
            expected_terminal_ordinal: 2,
            first_ordinal: 1,
            expected_count: 2,
            prefix_count: 2,
            last_record_present: 1,
            actual_ordinal: 2,
            actual_head: 8,
            fault_reason: 2,
            fault_flags: 1 << 8,
            address_valid: 1,
            actual_address: a.guard_iova,
            ..abi::iommu_probe::Observation::default()
        };
        actual.raw_fault[0] = 2;
        actual.raw_fault[4..8].copy_from_slice(&actual.fault_flags.to_le_bytes());
        actual.raw_fault[8..12].copy_from_slice(&a.endpoint.to_le_bytes());
        actual.raw_fault[16..24].copy_from_slice(&a.guard_iova.to_le_bytes());
        actual.fault_digest = Sha256::digest(actual.raw_fault).into();
        let mut audit = abi::iommu_probe::FaultAuditV2 {
            version: abi::iommu_probe::VERSION,
            size: 2432,
            flags: 7,
            nonce: a.nonce,
            backend: a.backend_incarnation,
            endpoint: a.endpoint,
            target_pid: a.pid,
            window_state: abi::iommu_probe::WINDOW_PREFIX_COMPLETE,
            observed_present: 1,
            observed_ordinal: 2,
            first_ordinal: 1,
            expected_count: 2,
            prefix_count: 2,
            count: 2,
            last_used: 2,
            capacity: 32,
            ..abi::iommu_probe::FaultAuditV2::default()
        };
        for (index, record) in audit.records.iter_mut().take(2).enumerate() {
            *record = abi::iommu_probe::FaultAuditRecordV1 {
                backend: a.backend_incarnation,
                ordinal: index as u16 + 1,
                head: index as u16 + 7,
                raw: actual.raw_fault,
                digest: actual.fault_digest,
                ..abi::iommu_probe::FaultAuditRecordV1::default()
            };
        }
        let mut sealed_audit = audit;
        sealed_audit.window_state = abi::iommu_probe::WINDOW_CLOSED_SEALED;
        let f = FaultObserved {
            armed: a,
            control_trace: TRACE + 3,
            control_seq: 7,
            actual,
            audit,
        };
        assert!(o.accept_fault(f));
        assert_eq!(o.next_control(true, 0), Some(3));
        o.begin_control(3, TRACE + 4).unwrap();
        o.accept_control(3, TRACE + 4, reply(8));
        o.append(&closed().encode());
        o.observe_exit(0);
        assert!(o.record(true, 0).is_none());
        assert!(o.accept_isolation(IsolationClosed {
            fault: f.details(),
            sealed_audit,
            control_trace: TRACE + 4,
            control_seq: 8,
            before: [9; 32],
            after: [9; 32]
        }));
        assert!(o.record(true, 0).is_some());
        assert!(
            !o.accept_fault(f),
            "duplicate parent fault is sticky invalidation"
        );
        assert!(o.record(true, 0).is_none());
    }
    #[test]
    fn mapped_completion_needs_both_arm_halves_and_same_generation_before_close() {
        // All three arrivals can be reordered by the independent transports.
        for order in [
            [0, 1, 2],
            [0, 2, 1],
            [1, 0, 2],
            [1, 2, 0],
            [2, 0, 1],
            [2, 1, 0],
        ] {
            let (mut o, a, d) = mapped_pending();
            for (n, arrival) in order.into_iter().enumerate() {
                match arrival {
                    0 => assert!(o.accept_armed(a)),
                    1 => o.accept_control(1, TRACE + 2, reply(6)),
                    _ => {
                        for part in d.encode().chunks(3) {
                            o.append(part);
                        }
                    }
                }
                assert_eq!(o.next_control(true, 0), (n == 2).then_some(2));
            }
            o.begin_control(2, TRACE + 3).unwrap();
            o.accept_control(2, TRACE + 3, reply(7));
            o.append(&closed().encode());
            o.observe_exit(0);
            assert!(o.record(true, 0).is_some());
            assert!(o.record(true, 1).is_none());
        }
        for mutation in 0..8 {
            let (mut o, a, mut d) = mapped_pending();
            match mutation {
                0 => d.pid += 1,
                1 => d.trace += 1,
                2 => d.seq += 1,
                3 => d.image[0] ^= 1,
                4 => d.nonce += 1,
                5 => d.projection += 1,
                6 => d.mapping_generation += 1,
                _ => d.fence += 1,
            }
            assert!(o.accept_armed(a));
            o.accept_control(1, TRACE + 2, reply(6));
            o.append(&d.encode());
            assert!(o.failed(), "mismatched completion {mutation}");
            assert!(o.next_control(true, 0).is_none());
        }
    }
    #[test]
    fn mapped_completion_cannot_replace_arm_or_survive_replay_or_deadline() {
        let (mut o, a, d) = mapped_pending();
        o.append(&d.encode());
        o.accept_control(1, TRACE + 2, reply(6));
        assert!(o.next_control(true, 0).is_none());
        assert!(o.record(true, 0).is_none());
        assert!(!o.accept_armed(abi::gpu_arm::Observation {
            nonce: a.nonce + 1,
            ..a
        }));
        let (mut o, a, d) = mapped_pending();
        assert!(o.accept_armed(a));
        o.accept_control(1, TRACE + 2, reply(6));
        o.append(&d.encode());
        o.append(&d.encode());
        assert!(o.failed());
        assert!(o.next_control(true, 0).is_none());
        let (mut o, a, d) = mapped_pending();
        o.expire_incomplete(30, 30, false);
        o.append(&d.encode());
        assert!(!o.accept_armed(a));
        assert!(o.next_control(true, 0).is_none());
        let (mut o, _, d) = mapped_pending();
        o.controls[1] = ControlState::Unsent;
        o.append(&d.encode());
        assert!(o.failed(), "data arriving before ARM was sent is invalid");
    }
    #[test]
    fn scanout_requires_both_actual_completion_records_before_close_and_exit() {
        use libos_common::virtio::gpu_probe::scanout::ScanoutV3;
        for (mode, mutation) in [
            abi::gpu_arm::Mode::ScanoutClose,
            abi::gpu_arm::Mode::FrameCycleClose,
        ]
        .into_iter()
        .flat_map(|mode| (0..6).map(move |mutation| (mode, mutation)))
        {
            let (mut o, a, d) = mapped_pending();
            o.mode = mode;
            assert!(o.accept_armed(a));
            o.accept_control(1, TRACE + 2, reply(6));
            o.append(&d.encode());
            assert!(o.next_control(true, 0).is_none());
            let mut s = ScanoutV3 {
                mode,
                frame_count: libos_common::virtio::gpu_probe::scanout::frame_count(mode),
                first_present_ms: 1,
                last_present_ms: 1200,
                frames: [5; 32],
                pid: PID,
                trace: TRACE,
                seq: 4,
                nonce: d.nonce,
                projection: d.projection,
                mapping: d.mapping_generation,
                used: libos_common::virtio::gpu_probe::scanout::command_count(mode),
                cursor_used: 3,
                cursor_digest: [4; 32],
                first_frame: [1; 32],
                second_frame: [2; 32],
                responses: [3; 32],
            };
            match mutation {
                1 => s.mapping += 1,
                2 => s.nonce += 1,
                3 => s.seq += 1,
                4 => s.second_frame = s.first_frame,
                5 => {
                    s.mode = if mode == abi::gpu_arm::Mode::ScanoutClose {
                        abi::gpu_arm::Mode::FrameCycleClose
                    } else {
                        abi::gpu_arm::Mode::ScanoutClose
                    };
                    s.frame_count = libos_common::virtio::gpu_probe::scanout::frame_count(s.mode);
                    s.used = libos_common::virtio::gpu_probe::scanout::command_count(s.mode);
                }
                _ => {}
            }
            for part in s.encode().chunks(3) {
                o.append(part);
            }
            if mutation != 0 {
                assert!(o.failed());
                assert!(o.next_control(true, 0).is_none());
                continue;
            }
            assert_eq!(o.next_control(true, 0), Some(2));
            o.begin_control(2, TRACE + 3).unwrap();
            o.accept_control(2, TRACE + 3, reply(7));
            o.append(&closed().encode());
            o.observe_exit(0);
            assert!(o.record(true, 0).is_some());
        }
    }
    #[test]
    fn arm_close_requires_observation_and_control_reply_before_same_nonce_close() {
        let prepare = || {
            let mut o = Observation::new(TRACE, [7; 32], abi::gpu_arm::Mode::ArmClose);
            o.accept_spawn(reply(4));
            o.append(&ready().encode());
            o.begin_control(0, TRACE + 1).unwrap();
            o.accept_control(0, TRACE + 1, reply(5));
            let c = o.begin_control(1, TRACE + 2).unwrap();
            assert_eq!(c.operation, libos_common::virtio::gpu_probe::control::ARM);
            o
        };
        let v = abi::gpu_arm::Observation {
            pid: PID,
            spawn_trace: TRACE,
            spawn_seq: 4,
            image: [7; 32],
            arm_trace: TRACE + 2,
            arm_seq: 6,
            nonce: closed().nonce,
            backend_incarnation: 1,
            projection_generation: ready().projection_generation,
            guard_iova: 0x1000,
            endpoint: 24,
        };
        for observation_first in [true, false] {
            let mut o = prepare();
            assert!(o.next_control(true, 0).is_none());
            if observation_first {
                assert!(o.accept_armed(v));
            } else {
                o.accept_control(1, TRACE + 2, reply(6));
            }
            assert!(
                o.next_control(true, 0).is_none(),
                "one half is insufficient"
            );
            if observation_first {
                o.accept_control(1, TRACE + 2, reply(6));
            } else {
                assert!(o.accept_armed(v));
            }
            let close = o.begin_control(2, TRACE + 3).unwrap();
            assert_eq!(close.operation, CLOSE);
            o.accept_control(2, TRACE + 3, reply(7));
            o.append(&closed().encode());
            o.observe_exit(0);
            assert!(o.record(true, 0).is_some());
        }
        for bad in [
            abi::gpu_arm::Observation { spawn_seq: 5, ..v },
            abi::gpu_arm::Observation {
                arm_trace: TRACE + 3,
                ..v
            },
            abi::gpu_arm::Observation {
                image: [8; 32],
                ..v
            },
            abi::gpu_arm::Observation {
                projection_generation: 6,
                ..v
            },
        ] {
            let mut o = prepare();
            assert!(!o.accept_armed(bad));
            assert!(o.failed());
        }
        let mut cpu = observation();
        assert!(!cpu.accept_armed(v));
        let mut late = prepare();
        late.expire_incomplete(31, 30, false);
        assert!(!late.accept_armed(v));
        assert!(late.next_control(true, 0).is_none());
        let mut o = prepare();
        assert!(o.accept_armed(v));
        assert!(!o.accept_armed(v));
    }

    #[test]
    fn retirement_progress_survives_known_exit_but_is_not_cpu_closure() {
        let mut o = observation();
        o.observe_exit(0);
        let p = abi::gpu_progress::ProgressV1 {
            pid: PID,
            trace: TRACE,
            request_seq: 4,
            image: [7; 32],
            stage: abi::gpu_progress::PARENT_RETIRED,
            transition: abi::gpu_progress::RETURNED,
            ordinal: 9,
            completed: 10,
            status: 0,
            monotonic_ms: 1,
            sample_seq: 1,
            loss: 0,
        };
        assert!(o.accept_progress(p));
        assert_eq!(o.retirement, Some(p));
        let mut late = observation();
        late.observe_exit(0);
        late.expire_incomplete(31, 30, true);
        assert!(
            !late.accept_progress(p),
            "late terminal cannot erase deadline failure"
        );
        assert_eq!(late.failure.unwrap().reason, FailureReason::Deadline);

        assert!(
            o.record(true, 0).is_none(),
            "retirement data alone lacks READY/CLOSED/controls"
        );
        assert!(
            !o.accept_progress(p),
            "duplicate terminal is sticky invalidation"
        );
        for bad in [
            abi::gpu_progress::ProgressV1 { pid: PID + 1, ..p },
            abi::gpu_progress::ProgressV1 {
                trace: TRACE + 1,
                ..p
            },
            abi::gpu_progress::ProgressV1 {
                request_seq: 5,
                ..p
            },
            abi::gpu_progress::ProgressV1 {
                image: [8; 32],
                ..p
            },
            abi::gpu_progress::ProgressV1 {
                stage: abi::gpu_progress::PREPARED,
                ..p
            },
        ] {
            let mut o = observation();
            o.observe_exit(0);
            assert!(!o.accept_progress(bad));
            assert!(o.retirement.is_none());
        }
    }
    const PID: u32 = (1 << abi::proc::PID_INDEX_BITS_V1) | 41;
    const TRACE: u64 = abi::spawn::SPAWN_TRACE_STDOUT_SINK_BINDING_REQUIRED | 1;
    #[test]
    fn actual_prepare_failure_keeps_error_and_never_dispatches_control() {
        use libos_common::virtio::gpu_probe::control::{
            PREPARE_FAILED_DETAIL_BASE, PreparationFailureV1, PrepareErrorV1,
        };
        let value = PreparationFailureV1 {
            pid: PID,
            spawn_trace: TRACE,
            spawn_seq: 4,
            image: [7; 32],
            error: PrepareErrorV1::ResetUnknown,
        };
        for stride in [1, 3, 64, 128] {
            let mut o = Observation::new(TRACE, [7; 32], abi::gpu_arm::Mode::CpuClose);
            o.accept_spawn(reply(4));
            for part in value.encode().chunks(stride) {
                o.append(part);
            }
            assert_eq!(
                o.failure,
                Some(Failure {
                    reason: FailureReason::Control,
                    detail: PREPARE_FAILED_DETAIL_BASE | 4
                })
            );
            assert!(o.next_control(true, 0).is_none());
            assert!(o.dispatch_candidate().is_none());
            assert!(o.record(true, 0).is_none());
            o.invalidate(FailureReason::Deadline, 1);
            assert_eq!(o.failure.unwrap().detail, PREPARE_FAILED_DETAIL_BASE | 4);
        }
        for bad in [
            PreparationFailureV1 {
                pid: PID + 1,
                ..value
            },
            PreparationFailureV1 {
                spawn_trace: TRACE + 1,
                ..value
            },
            PreparationFailureV1 {
                spawn_seq: 5,
                ..value
            },
            PreparationFailureV1 {
                image: [8; 32],
                ..value
            },
        ] {
            let mut o = Observation::new(TRACE, [7; 32], abi::gpu_arm::Mode::CpuClose);
            o.accept_spawn(reply(4));
            o.append(&bad.encode());
            assert_eq!(o.failure.unwrap().reason, FailureReason::Output);
        }
        let mut o = Observation::new(TRACE, [7; 32], abi::gpu_arm::Mode::CpuClose);
        o.accept_spawn(reply(4));
        let mut bad = value.encode().to_vec();
        bad.push(0);
        o.append(&bad);
        assert_eq!(o.failure.unwrap().reason, FailureReason::Output);
    }
    #[test]
    fn gpu_failure_keeps_first_cause_and_cannot_become_success() {
        let mut o = Observation::new(TRACE, [7; 32], abi::gpu_arm::Mode::CpuClose);
        o.invalidate(FailureReason::Deadline, 17);
        o.invalidate(FailureReason::SpawnResponse, 99);
        assert!(o.failed());
        assert_eq!(
            o.failure,
            Some(Failure {
                reason: FailureReason::Deadline,
                detail: 17
            })
        );
        assert!(o.record(true, 0).is_none());
        assert!(o.dispatch_candidate().is_none());
    }
    fn reply(seq: u64) -> SpawnResponseV2 {
        SpawnResponseV2 {
            status: 0,
            reason: 0,
            pid: PID,
            cap_count: 0,
            req_seq: seq,
        }
    }
    fn ready() -> ReadyV1 {
        ReadyV1 {
            pid: PID,
            endpoint: 24,
            endpoint_resource: 0xf0000002,
            projection_generation: 5,
            endpoint_incarnation: 2,
            address_space_incarnation: 3,
            offered: 3 << 32,
            config_generation: 1,
            ram_mapping_generation: 9,
            notify_offsets: [0, 4],
            queue_iovas: [0x40000000, 0x40002000],
        }
    }
    fn observation() -> Observation {
        let mut o = Observation::new(TRACE, [7; 32], abi::gpu_arm::Mode::CpuClose);
        o.accept_spawn(reply(4));
        for bytes in ready().encode().chunks(3) {
            o.append(bytes);
        }
        o
    }
    fn close(o: &mut Observation) {
        for i in 0..2 {
            let trace = TRACE + 1 + i as u64;
            assert_eq!(o.next_control(true, 0), Some(i));
            let control = o.begin_control(i, trace).unwrap();
            assert_eq!(control.operation, if i == 0 { PREPARE } else { CLOSE });
            assert!(o.next_control(true, 0).is_none());
            o.accept_control(i, trace, reply(5 + i as u64));
        }
    }
    fn closed() -> ClosedObservationV1 {
        ClosedObservationV1 {
            pid: PID,
            spawn_seq: 4,
            spawn_trace: TRACE,
            projection_generation: 5,
            nonce: 17,
            query_status: -(abi::errno::EPERM as i32),
        }
    }
    fn progress(sample_seq: u64) -> abi::gpu_progress::ProgressV1 {
        abi::gpu_progress::ProgressV1 {
            pid: 0,
            trace: TRACE,
            request_seq: 4,
            image: [7; 32],
            stage: abi::gpu_progress::HANDLER,
            transition: abi::gpu_progress::ENTER,
            ordinal: 0,
            completed: 0,
            status: 0,
            monotonic_ms: sample_seq,
            sample_seq,
            loss: 0,
        }
    }
    #[test]
    fn gpu_progress_is_not_spawn_authority_and_rejects_unexplained_gaps_and_wrong_identity() {
        let mut o = Observation::new(TRACE, [7; 32], abi::gpu_arm::Mode::CpuClose);
        assert!(o.accept_progress(progress(1)));
        let mut incomplete = Observation::new(TRACE, [7; 32], abi::gpu_arm::Mode::CpuClose);
        incomplete.accept_progress(progress(1));
        let mut skipped = progress(3);
        skipped.loss = 1;
        assert!(incomplete.accept_progress(skipped));
        assert!(incomplete.progress.unwrap().loss > 0);
        assert_eq!(o.pid, 0);
        assert_eq!(o.seq, 0);
        assert!(o.dispatch_candidate().is_none());
        let mut p = progress(2);
        p.pid = PID;
        p.stage = abi::gpu_progress::COMMIT;
        assert!(o.accept_progress(p));
        o.accept_spawn(reply(4));
        assert!(!o.failed());
        assert_eq!(o.dispatch_candidate(), Some(PID));
        for fault in 0..7 {
            let mut o = Observation::new(TRACE, [7; 32], abi::gpu_arm::Mode::CpuClose);
            o.accept_progress(progress(1));
            let mut p = progress(2);
            match fault {
                0 => p.sample_seq = 1,
                1 => p.sample_seq = 3,
                2 => {
                    p.loss = 1;
                    p.sample_seq = 4;
                }
                3 => p.trace += 1,
                4 => p.request_seq += 1,
                5 => p.image[0] ^= 1,
                _ => p.monotonic_ms = 0,
            }
            assert!(!o.accept_progress(p));
            assert!(o.failed());
        }
    }
    #[test]
    fn gpu_frontend_exact_order_fragments_and_terminal_are_required() {
        let mut o = observation();
        assert_eq!(o.dispatch_candidate(), Some(PID));
        assert_eq!(o.dispatch_candidate(), None);
        assert!(o.record(true, 0).is_none());
        close(&mut o);
        for part in closed().encode().chunks(5) {
            o.append(part);
        }
        assert!(o.record(true, 0).is_none());
        o.observe_exit(0);
        let record = o.record(true, 0).unwrap();
        assert_eq!(record[8..12], 7u32.to_le_bytes());
        assert_eq!(record[128..256], ready().encode());
        assert!(o.record(false, 0).is_none());
        assert!(o.record(true, 1).is_none());
        o.append(&[0]);
        assert!(o.record(true, 0).is_none());
    }
    #[test]
    fn gpu_frontend_rejects_wrong_identity_duplicate_reordered_and_unknown_control() {
        for fault in 0..7 {
            let mut o = observation();
            let mut r = reply(5);
            match fault {
                0 => r.pid += 1,
                1 => r.req_seq = 4,
                2 => r.status = 1,
                3 => r.reason = 1,
                4 => r.cap_count = 1,
                _ => {}
            }
            o.begin_control(0, TRACE + 1).unwrap();
            if fault == 5 {
                o.accept_control(1, TRACE + 2, r);
            } else {
                o.accept_control(0, if fault == 6 { TRACE + 2 } else { TRACE + 1 }, r);
            }
            assert!(o.failed());
            assert!(o.next_control(true, 0).is_none());
        }
        let mut o = observation();
        o.begin_control(0, TRACE + 1).unwrap();
        assert!(o.begin_control(0, TRACE + 1).is_none());
        assert!(o.failed());
        let mut o = observation();
        o.append(&closed().encode());
        assert!(o.next_control(true, 0).is_none());
        assert!(o.failed());
    }
    #[test]
    fn gpu_frontend_rejects_loss_malformed_ready_and_wrong_closed_generation() {
        for fault in 0..6 {
            let mut o = observation();
            if fault == 0 {
                assert!(o.next_control(true, 1).is_none());
            }
            if fault == 1 {
                o.bytes[12] ^= 1;
                assert!(o.next_control(true, 0).is_none());
            }
            if fault <= 1 {
                assert!(o.failed());
                continue;
            }
            close(&mut o);
            let mut c = closed();
            match fault {
                2 => c.pid += 1,
                3 => c.spawn_seq += 1,
                4 => c.spawn_trace += 1,
                _ => c.projection_generation += 1,
            }
            o.append(&c.encode());
            o.observe_exit(0);
            assert!(o.record(true, 0).is_none());
        }
    }
    #[test]
    fn gpu_frontend_spawn_and_exit_failures_are_sticky() {
        let mut o = Observation::new(TRACE, [7; 32], abi::gpu_arm::Mode::CpuClose);
        o.append(&[0]);
        assert!(o.failed());
        let mut o = observation();
        o.accept_spawn(reply(4));
        assert!(o.failed());
        let mut o = observation();
        close(&mut o);
        o.append(&closed().encode());
        o.observe_exit(1);
        assert!(o.record(true, 0).is_none());
    }
    #[test]
    fn gpu_frontend_events_are_diagnostic_but_lossless_or_invalidate() {
        for event in [
            abi::klog2::KlogEventId::GpuProbeCpuClosedObserved,
            abi::klog2::KlogEventId::GpuProbeCycleInvalidated,
        ] {
            assert_eq!(
                abi::klog2::event_class_of(event as u32),
                abi::klog2::EventClass::Diagnostic
            );
            assert_eq!(
                abi::klog2::overflow_policy_of(event as u32),
                abi::klog2::OverflowPolicy::LosslessOrInvalidate
            );
        }
    }
}
