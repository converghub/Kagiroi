//! One retained preparation owner. Data/diagnostics never enable DMA.
use abi::{capability::CapToken, iommu_activation as wire, iommu_control};
use spin::Mutex;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Phase {
    Empty,
    Preparing,
    Prepared,
    Committing,
    Committed,
    Retiring,
    Retired,
    Cancelling,
    Cancelled,
    Unknown,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Error {
    InvalidScope,
    Replay,
    Unknown,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Snapshot {
    pub phase: Phase,
    pub pending_operation: Option<u32>,
    pub observed_status: Option<isize>,
    pub nonce: Option<u64>,
    pub attempts: u8,
}
pub(super) struct Scope {
    request: wire::Request,
    incarnation: u64,
    endpoints: u32,
}
#[derive(Clone, Copy)]
pub(super) struct PreparedScope {
    pub root: CapToken,
    pub nonce: u64,
    pub incarnation: u64,
    pub bindings: [CapToken; wire::MAX_BINDINGS],
    pub binding_count: usize,
}
impl Scope {
    pub(super) fn new(
        root: iommu_control::Reply,
        bindings: &[iommu_control::Reply],
    ) -> Result<Self, Error> {
        if !root.canonical()
            || root.kind != iommu_control::KIND_ROOT
            || root.backend_incarnation == 0
            || root.endpoint_count == 0
            || root.endpoint_count > 128
            || bindings.is_empty()
            || bindings.len() > wire::MAX_BINDINGS
        {
            return Err(Error::InvalidScope);
        }
        let mut caps = [CapToken::default(); wire::MAX_BINDINGS];
        for (i, binding) in bindings.iter().enumerate() {
            if !binding.canonical()
                || binding.kind != iommu_control::KIND_BINDING
                || binding.backend_incarnation != root.backend_incarnation
                || binding.endpoint_count != root.endpoint_count
                || binding.binding_generation == 0
                || binding.endpoint_generation == 0
                || binding.domain_generation == 0
                || binding.hardware_domain == 0
                || bindings[..i].iter().any(|b| b.endpoint == binding.endpoint)
            {
                return Err(Error::InvalidScope);
            }
            caps[i] = binding.capability;
        }
        let request = wire::Request::prepare(root.capability, &caps[..bindings.len()])
            .ok_or(Error::InvalidScope)?;
        Ok(Self {
            request,
            incarnation: root.backend_incarnation,
            endpoints: root.endpoint_count,
        })
    }
}
struct State {
    phase: Phase,
    scope: Option<Scope>,
    pending: Option<wire::Request>,
    prepared: Option<wire::Reply>,
    status: Option<isize>,
    attempts: u8,
    evidence_request: Option<wire::Request>,
    evidence: Option<wire::Evidence>,
    commit_request: Option<wire::Request>,
    committed: Option<wire::CommitReceipt>,
    retired: Option<wire::RetirementReceipt>,
}
pub(super) struct Owner {
    state: Mutex<State>,
    // Distinct stable cells survive callback unwind and error output.
    output: [Mutex<[u8; wire::Reply::WIRE_BYTES]>; 2],
    evidence_output: Mutex<[u8; wire::Evidence::WIRE_BYTES]>,
    commit_output: Mutex<[u8; wire::CommitReceipt::WIRE_BYTES]>,
    retirement_output: Mutex<[u8; wire::RetirementReceipt::WIRE_BYTES]>,
}
impl Owner {
    pub(super) const fn new() -> Self {
        Self {
            state: Mutex::new(State {
                phase: Phase::Empty,
                scope: None,
                pending: None,
                prepared: None,
                status: None,
                attempts: 0,
                evidence_request: None,
                evidence: None,
                commit_request: None,
                committed: None,
                retired: None,
            }),
            output: [
                Mutex::new([0; wire::Reply::WIRE_BYTES]),
                Mutex::new([0; wire::Reply::WIRE_BYTES]),
            ],
            evidence_output: Mutex::new([0; wire::Evidence::WIRE_BYTES]),
            commit_output: Mutex::new([0; wire::CommitReceipt::WIRE_BYTES]),
            retirement_output: Mutex::new([0; wire::RetirementReceipt::WIRE_BYTES]),
        }
    }
    pub(super) fn snapshot(&self) -> Snapshot {
        let state = self.state.lock();
        Snapshot {
            phase: state.phase,
            pending_operation: state.pending.map(|r| r.operation),
            observed_status: state.status,
            nonce: state.prepared.map(|r| r.nonce),
            attempts: state.attempts,
        }
    }
    pub(super) fn can_retire(&self) -> bool {
        matches!(
            self.state.lock().phase,
            Phase::Empty | Phase::Cancelled | Phase::Retired
        )
    }
    pub(super) fn prepared_scope(&self) -> Result<PreparedScope, Error> {
        let state = self.state.lock();
        if !matches!(state.phase, Phase::Prepared | Phase::Committed) || state.pending.is_some() {
            return Err(Error::Unknown);
        }
        let scope = state.scope.as_ref().ok_or(Error::Unknown)?;
        let prepared = state.prepared.ok_or(Error::Unknown)?;
        Ok(PreparedScope {
            root: scope.request.root,
            nonce: prepared.nonce,
            incarnation: scope.incarnation,
            bindings: scope.request.bindings,
            binding_count: scope.request.binding_count as usize,
        })
    }
    pub(super) fn proposal_allowed(&self) -> bool {
        matches!(
            self.state.lock().phase,
            Phase::Empty | Phase::Prepared | Phase::Committed
        )
    }
    pub(super) fn evidence(&self) -> Option<wire::Evidence> {
        self.state.lock().evidence
    }
    pub(super) fn committed(&self) -> Option<wire::CommitReceipt> {
        self.state.lock().committed
    }
    pub(super) fn commit_with(
        &self,
        mut invoke: impl FnMut(&wire::Request, &mut [u8; wire::CommitReceipt::WIRE_BYTES]) -> isize,
    ) -> Result<(), Error> {
        use sha2::{Digest, Sha256};
        let (request, evidence) = {
            let mut s = self.state.lock();
            if s.phase != Phase::Prepared || s.pending.is_some() || s.commit_request.is_some() {
                return Err(Error::Replay);
            }
            let evidence = s.evidence.ok_or(Error::InvalidScope)?;
            let request = wire::Request {
                operation: wire::COMMIT,
                ..wire::Request::abort(
                    s.scope.as_ref().ok_or(Error::Unknown)?.request.root,
                    evidence.nonce,
                )
            };
            s.phase = Phase::Committing;
            s.pending = Some(request);
            s.commit_request = Some(request);
            s.status = None;
            s.attempts += 1;
            (request, evidence)
        };
        let mut output = self.commit_output.lock();
        let status = invoke(&request, &mut output);
        let receipt = wire::CommitReceipt::decode(&output[..]);
        let mut s = self.state.lock();
        s.status = Some(status);
        if s.phase != Phase::Committing
            || s.pending != Some(request)
            || status != 0
            || receipt.is_none_or(|r| {
                r.nonce != evidence.nonce
                    || r.backend != evidence.backend
                    || r.evidence_digest != <[u8; 32]>::from(Sha256::digest(evidence.encode()))
            })
        {
            s.phase = Phase::Unknown;
            return Err(Error::Unknown);
        }
        s.committed = receipt;
        s.pending = None;
        s.phase = Phase::Committed;
        Ok(())
    }
    pub(super) fn observe_evidence_with(
        &self,
        pid: u32,
        mut invoke: impl FnMut(&wire::Request, &mut [u8; wire::Evidence::WIRE_BYTES]) -> isize,
    ) -> Result<(), Error> {
        if !abi::proc::exact_pid_identity_is_valid_v1(pid) {
            return Err(Error::InvalidScope);
        }
        let (request, expected) = {
            let mut s = self.state.lock();
            if s.phase != Phase::Prepared || s.pending.is_some() || s.evidence_request.is_some() {
                return Err(Error::Replay);
            }
            let expected = s.prepared.ok_or(Error::Unknown)?;
            let request = wire::Request {
                operation: wire::OBSERVE_EVIDENCE,
                ..wire::Request::abort(
                    s.scope.as_ref().ok_or(Error::Unknown)?.request.root,
                    expected.nonce,
                )
            };
            s.evidence_request = Some(request);
            s.pending = Some(request);
            s.status = None;
            s.attempts += 1;
            (request, expected)
        };
        let mut output = self.evidence_output.lock();
        let status = invoke(&request, &mut output);
        let evidence = wire::Evidence::decode(&output[..]);
        let mut s = self.state.lock();
        s.status = Some(status);
        if s.pending != Some(request)
            || s.evidence_request != Some(request)
            || status != 0
            || evidence.is_none_or(|e| {
                e.nonce != expected.nonce
                    || e.backend != expected.backend_incarnation
                    || e.owner_pid != pid
                    || e.root_resource != request.root.res_id
                    || e.binding_count != expected.binding_count
                    || e.endpoint_count != expected.endpoint_count
                    || e.inventory_digest != expected.inventory_digest
                    || e.expected_binding_digest != expected.expected_binding_digest
            })
        {
            s.phase = Phase::Unknown;
            return Err(Error::Unknown);
        }
        s.evidence = evidence;
        s.pending = None;
        Ok(())
    }
    pub(super) fn prepare_with(
        &self,
        scope: Scope,
        mut invoke: impl FnMut(&wire::Request, &mut [u8; wire::Reply::WIRE_BYTES]) -> isize,
    ) -> Result<(), Error> {
        let request = {
            let mut state = self.state.lock();
            if state.phase != Phase::Empty {
                return Err(Error::Replay);
            }
            let request = scope.request;
            state.scope = Some(scope);
            state.phase = Phase::Preparing;
            state.pending = Some(request);
            state.status = None;
            state.attempts = 1;
            request
        };
        let mut output = self.output[0].lock();
        let status = invoke(&request, &mut output);
        let reply = wire::Reply::decode(&output);
        let mut state = self.state.lock();
        state.status = Some(status);
        let scope = state.scope.as_ref().ok_or(Error::Unknown)?;
        if state.phase != Phase::Preparing
            || state.pending != Some(request)
            || status != 0
            || reply.is_none_or(|r| {
                r.phase != wire::PREPARED
                    || r.backend_incarnation != scope.incarnation
                    || r.endpoint_count != scope.endpoints
                    || r.binding_count != scope.request.binding_count
            })
        {
            state.phase = Phase::Unknown;
            return Err(Error::Unknown);
        }
        state.prepared = reply;
        state.pending = None;
        state.phase = Phase::Prepared;
        Ok(())
    }
    pub(super) fn retire_committed_with(
        &self,
        mut invoke: impl FnMut(&wire::Request, &mut [u8; wire::RetirementReceipt::WIRE_BYTES]) -> isize,
    ) -> Result<(), Error> {
        let (request, committed, expected_pid) = {
            let mut state = self.state.lock();
            if state.phase == Phase::Retired {
                return Ok(());
            }
            if state.phase != Phase::Committed || state.pending.is_some() {
                return Err(Error::Replay);
            }
            let committed = state.committed.ok_or(Error::Unknown)?;
            let scope = state.scope.as_ref().ok_or(Error::Unknown)?;
            let request = wire::Request {
                operation: wire::RETIRE_COMMITTED,
                ..wire::Request::abort(scope.request.root, committed.nonce)
            };
            let pid = state.evidence.ok_or(Error::Unknown)?.owner_pid;
            state.phase = Phase::Retiring;
            state.pending = Some(request);
            state.status = None;
            state.attempts += 1;
            (request, committed, pid)
        };
        let mut output = self.retirement_output.lock();
        let status = invoke(&request, &mut output);
        let reply = wire::RetirementReceipt::decode(output.as_slice());
        let mut state = self.state.lock();
        state.status = Some(status);
        if state.phase != Phase::Retiring
            || state.pending != Some(request)
            || status != 0
            || reply.is_none_or(|r| {
                r.nonce != committed.nonce
                    || r.backend != committed.backend
                    || r.domain_epoch != committed.domain_epoch
                    || r.owner_pid != expected_pid
                    || r.root_resource != request.root.res_id
                    || r.commit_journal_digest != committed.final_journal_digest
            })
        {
            state.phase = Phase::Unknown;
            return Err(Error::Unknown);
        }
        state.retired = reply;
        state.pending = None;
        state.phase = Phase::Retired;
        Ok(())
    }
    pub(super) fn abort_with(
        &self,
        mut invoke: impl FnMut(&wire::Request, &mut [u8; wire::Reply::WIRE_BYTES]) -> isize,
    ) -> Result<(), Error> {
        let (request, prepared) = {
            let mut state = self.state.lock();
            if matches!(state.phase, Phase::Empty | Phase::Cancelled) {
                return Ok(());
            }
            if state.phase != Phase::Prepared || state.pending.is_some() {
                return Err(Error::Unknown);
            }
            let prepared = state.prepared.ok_or(Error::Unknown)?;
            let request = wire::Request::abort(
                state.scope.as_ref().ok_or(Error::Unknown)?.request.root,
                prepared.nonce,
            );
            state.phase = Phase::Cancelling;
            state.pending = Some(request);
            state.status = None;
            state.attempts += 1;
            (request, prepared)
        };
        let mut output = self.output[1].lock();
        let status = invoke(&request, &mut output);
        let reply = wire::Reply::decode(&output);
        let mut state = self.state.lock();
        state.status = Some(status);
        if state.phase != Phase::Cancelling
            || state.pending != Some(request)
            || status != 0
            || reply
                != Some(wire::Reply {
                    phase: wire::ABORTED,
                    ..prepared
                })
        {
            state.phase = Phase::Unknown;
            return Err(Error::Unknown);
        }
        state.pending = None;
        state.phase = Phase::Cancelled;
        Ok(())
    }
}

#[cfg(all(target_arch = "aarch64", target_os = "none"))]
pub(super) fn native(request: &wire::Request, output: &mut [u8; wire::Reply::WIRE_BYTES]) -> isize {
    unsafe {
        kagiroi_rt::sys::raw_syscall3(
            abi::syscall::SYS_EXO_IOMMU_ACTIVATION_PREPARE_V2,
            request as *const _ as usize,
            output.as_mut_ptr() as usize,
            0,
        )
    }
}

#[cfg(all(target_arch = "aarch64", target_os = "none"))]
pub(super) fn native_retirement(
    request: &wire::Request,
    output: &mut [u8; wire::RetirementReceipt::WIRE_BYTES],
) -> isize {
    unsafe {
        kagiroi_rt::sys::raw_syscall3(
            abi::syscall::SYS_EXO_IOMMU_ACTIVATION_PREPARE_V2,
            request as *const _ as usize,
            output.as_mut_ptr() as usize,
            0,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn cap(n: u32) -> CapToken {
        CapToken {
            res_id: (u32::from(abi::capability::IOMMU_RESOURCE_TYPE_V2) << 28) | n,
            rights: iommu_control::RIGHTS,
            mac: u64::from(n),
        }
    }
    fn scope() -> Scope {
        let mut root = iommu_control::Reply::empty();
        root.kind = iommu_control::KIND_ROOT;
        root.capability = cap(1);
        root.backend_incarnation = 9;
        root.endpoint_count = 3;
        let bindings = [2, 3].map(|n| iommu_control::Reply {
            kind: iommu_control::KIND_BINDING,
            capability: cap(n),
            endpoint: n * 8,
            endpoint_generation: 10 + u64::from(n),
            domain_generation: 20 + u64::from(n),
            binding_generation: 30 + u64::from(n),
            hardware_domain: 100 + n,
            ..root
        });
        Scope::new(root, &bindings).unwrap()
    }
    fn reply() -> wire::Reply {
        wire::Reply {
            phase: wire::PREPARED,
            nonce: 17,
            backend_incarnation: 9,
            endpoint_count: 3,
            binding_count: 2,
            inventory_digest: [0x12; 32],
            expected_binding_digest: [0x34; 32],
        }
    }
    #[test]
    fn commit_receipt_is_one_shot_and_unknown_or_foreign_results_keep_the_pending_owner() {
        use sha2::{Digest, Sha256};
        for mode in 0..7 {
            let owner = Owner::new();
            owner
                .prepare_with(scope(), |_, out| {
                    *out = reply().encode();
                    0
                })
                .unwrap();
            let evidence = evidence_fixture();
            owner
                .observe_evidence_with(1, |_, out| {
                    *out = evidence.encode();
                    0
                })
                .unwrap();
            let receipt = wire::CommitReceipt {
                nonce: evidence.nonce,
                backend: evidence.backend,
                domain_epoch: evidence.nonce,
                evidence_digest: Sha256::digest(evidence.encode()).into(),
                final_journal_digest: [7; 32],
            };
            if mode == 6 {
                let failure = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    owner.commit_with(|_, out| {
                        out[0] = 99;
                        panic!("commit interrupted")
                    })
                }));
                assert!(failure.is_err());
                assert_eq!(owner.snapshot().phase, Phase::Committing);
                assert!(owner.snapshot().pending_operation.is_some());
            } else {
                let result = owner.commit_with(|req, out| {
                    assert_eq!(req.operation, wire::COMMIT);
                    assert!(req.canonical());
                    let mut r = receipt;
                    match mode {
                        2 => r.nonce += 1,
                        3 => r.backend += 1,
                        4 => r.evidence_digest[0] ^= 1,
                        5 => r.domain_epoch += 1,
                        _ => {}
                    }
                    *out = r.encode();
                    if mode == 1 { -abi::errno::EIO } else { 0 }
                });
                assert_eq!(result.is_ok(), mode == 0);
                if mode == 0 {
                    assert_eq!(owner.committed(), Some(receipt));
                    assert_eq!(owner.snapshot().phase, Phase::Committed);
                    assert!(owner.proposal_allowed());
                } else {
                    assert!(owner.committed().is_none());
                    assert_eq!(owner.snapshot().phase, Phase::Unknown);
                    assert!(owner.snapshot().pending_operation.is_some());
                }
            }
            assert_eq!(
                owner.commit_with(|_, _| panic!("commit replay")),
                Err(Error::Replay)
            );
            assert!(!owner.can_retire());
            assert!(owner.abort_with(|_, _| panic!("commit abort")).is_err());
        }
    }
    #[test]
    fn committed_retirement_is_distinct_exact_one_attempt_and_stops_unknown_replay() {
        use sha2::{Digest, Sha256};
        for mode in 0..8 {
            let owner = Owner::new();
            owner
                .prepare_with(scope(), |_, out| {
                    *out = reply().encode();
                    0
                })
                .unwrap();
            let evidence = evidence_fixture();
            owner
                .observe_evidence_with(1, |_, out| {
                    *out = evidence.encode();
                    0
                })
                .unwrap();
            let commit = wire::CommitReceipt {
                nonce: evidence.nonce,
                backend: evidence.backend,
                domain_epoch: evidence.nonce,
                evidence_digest: Sha256::digest(evidence.encode()).into(),
                final_journal_digest: [7; 32],
            };
            owner
                .commit_with(|_, out| {
                    *out = commit.encode();
                    0
                })
                .unwrap();
            let receipt = wire::RetirementReceipt {
                nonce: commit.nonce,
                backend: commit.backend,
                domain_epoch: commit.domain_epoch,
                owner_pid: 1,
                root_resource: cap(1).res_id,
                normal_count: 2,
                commit_journal_digest: commit.final_journal_digest,
                normal_audit_digest: [8; 32],
                hardware_fence_digest: [9; 32],
            };
            assert!(
                owner
                    .abort_with(|_, _| panic!("committed is not candidate"))
                    .is_err()
            );
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                owner.retire_committed_with(|request, out| {
                    assert_eq!(request.operation, wire::RETIRE_COMMITTED);
                    assert!(request.canonical());
                    let mut r = receipt;
                    match mode {
                        2 => {
                            r.nonce += 1;
                            r.domain_epoch += 1
                        }
                        3 => r.backend += 1,
                        4 => r.owner_pid = 2,
                        5 => r.root_resource += 1,
                        6 => r.commit_journal_digest = [10; 32],
                        7 => {
                            out[0] = 99;
                            panic!("retirement interrupted")
                        }
                        _ => {}
                    }
                    *out = r.encode();
                    if mode == 1 { -abi::errno::EIO } else { 0 }
                })
            }));
            if mode == 0 {
                result.unwrap().unwrap();
                assert!(owner.can_retire());
                assert!(!owner.proposal_allowed());
                assert_eq!(owner.snapshot().phase, Phase::Retired);
                owner
                    .retire_committed_with(|_, _| panic!("known terminal reissue"))
                    .unwrap();
            } else {
                assert!(result.is_err() || result.unwrap().is_err());
                assert!(!owner.can_retire());
                assert!(!owner.proposal_allowed());
                assert!(
                    owner
                        .retire_committed_with(|_, _| panic!("unknown replay"))
                        .is_err()
                );
            }
        }
    }
    fn evidence_fixture() -> wire::Evidence {
        wire::Evidence {
            rejection_count: 6,
            rejection_mask: 63,
            rejection_audit_digest: [9; 32],
            nonce: 17,
            backend: 9,
            owner_pid: 1,
            root_resource: cap(1).res_id,
            root_incarnation: 9,
            binding_count: 2,
            endpoint_count: 3,
            mapping_count: 2,
            retired_mappings: 2,
            device_count: 2,
            retired_devices: 2,
            inventory_digest: [0x12; 32],
            expected_binding_digest: [0x34; 32],
            command_acknowledged_route_model_digest: [3; 32],
            map_terminal_digest: [4; 32],
            device_terminal_digest: [5; 32],
            positive_ram_before_digest: [6; 32],
            positive_ram_after_digest: [7; 32],
            denied_audits_digest: [8; 32],
            positive_count: 1,
            denied_count: 1,
            first_command: 2,
            last_command: 10,
            next_command: 11,
        }
    }
    #[test]
    fn root_evidence_is_one_attempt_with_stable_output_and_exact_scope() {
        for mode in 0..7 {
            let owner = Owner::new();
            owner
                .prepare_with(scope(), |_, out| {
                    *out = reply().encode();
                    0
                })
                .unwrap();
            let e = evidence_fixture();
            assert!(e.valid());
            let result = owner.observe_evidence_with(1, |request, out| {
                assert_eq!(request.operation, wire::OBSERVE_EVIDENCE);
                assert!(request.canonical());
                assert_eq!(request.root, cap(1));
                assert_eq!(
                    owner.snapshot().pending_operation,
                    Some(wire::OBSERVE_EVIDENCE)
                );
                assert!(
                    owner
                        .observe_evidence_with(1, |_, _| panic!("reentrant query"))
                        .is_err()
                );
                let mut data = e;
                match mode {
                    1 => data.nonce += 1,
                    2 => data.backend += 1,
                    3 => data.owner_pid += 1,
                    4 => data.inventory_digest = [9; 32],
                    5 => data.retired_devices = 1,
                    _ => {}
                }
                *out = data.encode();
                if mode == 6 { -abi::errno::EIO } else { 0 }
            });
            assert_eq!(result.is_ok(), mode == 0);
            assert!(
                owner
                    .observe_evidence_with(1, |_, _| panic!("replay"))
                    .is_err()
            );
            if mode == 0 {
                assert_eq!(owner.evidence(), Some(e));
                assert_eq!(owner.snapshot().phase, Phase::Prepared);
            } else {
                assert!(owner.evidence().is_none());
                assert_eq!(owner.snapshot().phase, Phase::Unknown);
                assert!(!owner.can_retire());
                assert!(owner.abort_with(|_, _| panic!("unknown query")).is_err());
            }
        }
    }
    #[test]
    fn exact_prepare_abort_records_before_effect_and_closes_once() {
        let owner = Owner::new();
        let expected = scope().request;
        let mut calls = 0;
        owner
            .prepare_with(scope(), |request, output| {
                calls += 1;
                assert!(*request == expected);
                assert_eq!(owner.snapshot().phase, Phase::Preparing);
                assert_eq!(owner.snapshot().pending_operation, Some(wire::PREPARE));
                assert_eq!(
                    owner.prepare_with(scope(), |_, _| panic!("reentrant prepare")),
                    Err(Error::Replay)
                );
                assert!(!owner.can_retire());
                *output = reply().encode();
                0
            })
            .unwrap();
        assert_eq!(calls, 1);
        assert_eq!(owner.snapshot().nonce, Some(17));
        assert!(!owner.can_retire());
        owner
            .abort_with(|request, output| {
                calls += 1;
                assert!(request.canonical());
                assert_eq!(request.root, expected.root);
                assert_eq!(request.nonce, 17);
                assert_eq!(owner.snapshot().phase, Phase::Cancelling);
                assert_eq!(owner.snapshot().pending_operation, Some(wire::ABORT));
                assert!(owner.abort_with(|_, _| panic!("abort replay")).is_err());
                *output = wire::Reply {
                    phase: wire::ABORTED,
                    ..reply()
                }
                .encode();
                0
            })
            .unwrap();
        assert_eq!(calls, 2);
        assert!(owner.can_retire());
        assert!(!owner.proposal_allowed());
        owner.abort_with(|_, _| panic!("duplicate effect")).unwrap();
        assert_eq!(
            owner.prepare_with(scope(), |_, _| panic!("new generation missing")),
            Err(Error::Replay)
        );
    }
    #[test]
    fn malformed_wrong_scope_or_error_output_never_becomes_prepared_or_replayed() {
        let good = reply();
        for (status, actual) in [
            (-abi::errno::EIO, good),
            (
                0,
                wire::Reply {
                    phase: wire::ABORTED,
                    ..good
                },
            ),
            (
                0,
                wire::Reply {
                    backend_incarnation: 10,
                    ..good
                },
            ),
            (
                0,
                wire::Reply {
                    endpoint_count: 4,
                    ..good
                },
            ),
            (
                0,
                wire::Reply {
                    binding_count: 1,
                    ..good
                },
            ),
            (0, wire::Reply { nonce: 0, ..good }),
            (
                0,
                wire::Reply {
                    inventory_digest: [0; 32],
                    ..good
                },
            ),
        ] {
            let owner = Owner::new();
            let bytes = actual.encode();
            assert_eq!(
                owner.prepare_with(scope(), |_, output| {
                    *output = bytes;
                    status
                }),
                Err(Error::Unknown)
            );
            assert_eq!(owner.snapshot().phase, Phase::Unknown);
            assert_eq!(owner.snapshot().pending_operation, Some(wire::PREPARE));
            assert_eq!(*owner.output[0].lock(), bytes);
            assert!(!owner.can_retire());
            assert!(!owner.proposal_allowed());
            assert_eq!(
                owner.prepare_with(scope(), |_, _| panic!("unknown replay")),
                Err(Error::Replay)
            );
            assert_eq!(
                owner.abort_with(|_, _| panic!("untrusted nonce consumed")),
                Err(Error::Unknown)
            );
        }
    }
    #[test]
    fn unknown_abort_keeps_prepared_scope_and_blocks_every_later_effect() {
        for actual in [
            wire::Reply {
                phase: wire::ABORTED,
                nonce: 18,
                ..reply()
            },
            wire::Reply {
                phase: wire::ABORTED,
                expected_binding_digest: [0x55; 32],
                ..reply()
            },
        ] {
            let owner = Owner::new();
            owner
                .prepare_with(scope(), |_, out| {
                    *out = reply().encode();
                    0
                })
                .unwrap();
            assert_eq!(
                owner.abort_with(|_, out| {
                    *out = actual.encode();
                    0
                }),
                Err(Error::Unknown)
            );
            assert_eq!(owner.snapshot().nonce, Some(17));
            assert_eq!(owner.snapshot().pending_operation, Some(wire::ABORT));
            assert_eq!(*owner.output[1].lock(), actual.encode());
            assert!(!owner.can_retire());
            assert_eq!(
                owner.abort_with(|_, _| panic!("unknown abort replay")),
                Err(Error::Unknown)
            );
        }
    }
    #[test]
    fn callback_unwind_retains_each_output_cell_and_pending_request() {
        use std::panic::{AssertUnwindSafe, catch_unwind};
        for abort in [false, true] {
            let owner = Owner::new();
            if abort {
                owner
                    .prepare_with(scope(), |_, out| {
                        *out = reply().encode();
                        0
                    })
                    .unwrap();
            }
            let mut address = 0;
            let mut callback =
                |_: &wire::Request, out: &mut [u8; wire::Reply::WIRE_BYTES]| -> isize {
                    address = out.as_ptr() as usize;
                    out.fill(0x5a);
                    panic!("modeled interruption")
                };
            assert!(
                catch_unwind(AssertUnwindSafe(|| {
                    if abort {
                        owner.abort_with(&mut callback)
                    } else {
                        owner.prepare_with(scope(), &mut callback)
                    }
                }))
                .is_err()
            );
            let index = usize::from(abort);
            let cell = owner.output[index].lock();
            assert_eq!(cell.as_ptr() as usize, address);
            assert_eq!(*cell, [0x5a; 96]);
            drop(cell);
            assert_eq!(owner.snapshot().observed_status, None);
            assert_eq!(
                owner.snapshot().pending_operation,
                Some(if abort { wire::ABORT } else { wire::PREPARE })
            );
            assert!(!owner.can_retire());
            assert!(!owner.proposal_allowed());
            assert!(
                owner
                    .abort_with(|_, _| panic!("interruption replay"))
                    .is_err()
            );
        }
    }
    #[test]
    fn no_attempt_needs_no_abort_and_scope_rejects_foreign_or_partial_metadata() {
        let owner = Owner::new();
        owner.abort_with(|_, _| panic!("phantom abort")).unwrap();
        assert!(owner.can_retire());
        assert_eq!(owner.snapshot().attempts, 0);
        let scope = scope();
        let mut root = iommu_control::Reply::empty();
        root.kind = iommu_control::KIND_ROOT;
        root.capability = scope.request.root;
        root.backend_incarnation = 9;
        root.endpoint_count = 3;
        assert!(Scope::new(root, &[]).is_err());
        let binding = iommu_control::Reply {
            kind: iommu_control::KIND_BINDING,
            capability: cap(2),
            endpoint: 24,
            hardware_domain: 100,
            endpoint_generation: 1,
            domain_generation: 1,
            binding_generation: 1,
            ..root
        };
        assert!(Scope::new(root, &[binding, binding]).is_err());
        assert!(
            Scope::new(
                root,
                &[iommu_control::Reply {
                    backend_incarnation: 10,
                    ..binding
                }]
            )
            .is_err()
        );
    }
}
