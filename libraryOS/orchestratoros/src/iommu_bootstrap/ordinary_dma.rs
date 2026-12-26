//! Controller-owned RAM through canonical normal DMA, without boot-role bypass.
use super::{endpoint_activation::PreparedScope, endpoint_class::FULL_COHORT, endpoint_ram};
use abi::{
    capability::{CapToken, ClaimDispositionV1, ClaimReceiptV1, Rights},
    iommu_activation as a, iommu_control as c,
};
use spin::Mutex;
const DEVICES: usize = 2;
const PAGES: usize = 4;
#[repr(C, align(8))]
struct Pages([CapToken; PAGES]);
pub(super) trait Io: endpoint_ram::Io {
    fn register(&mut self, request: &c::DmaRegistrationRequestV2, output: &mut CapToken) -> isize;
    fn audit(
        &mut self,
        request: &a::Request,
        output: &mut [u8; a::NormalDmaAudit::WIRE_BYTES],
    ) -> isize;
}
struct State {
    started: bool,
    finished: bool,
    pending: Option<u32>,
    statuses: [Option<isize>; 24],
    allocations: [Option<isize>; DEVICES],
    requests: [Option<c::DmaRegistrationRequestV2>; DEVICES],
    audit_request: Option<a::Request>,
    audit_status: Option<isize>,
    audit: Option<a::NormalDmaAudit>,
}
pub(super) struct Owner {
    state: Mutex<State>,
    pages: [Mutex<Pages>; DEVICES],
    claims: [Mutex<ClaimReceiptV1>; DEVICES * PAGES],
    outputs: [Mutex<CapToken>; DEVICES],
    audit_output: Mutex<[u8; a::NormalDmaAudit::WIRE_BYTES]>,
}
impl Owner {
    pub(super) const fn new() -> Self {
        Self {
            state: Mutex::new(State {
                started: false,
                finished: false,
                pending: None,
                statuses: [None; 24],
                allocations: [None; DEVICES],
                requests: [None; DEVICES],
                audit_request: None,
                audit_status: None,
                audit: None,
            }),
            pages: [const {
                Mutex::new(Pages(
                    [CapToken {
                        res_id: 0,
                        rights: 0,
                        mac: 0,
                    }; PAGES],
                ))
            }; DEVICES],
            claims: [const {
                Mutex::new(ClaimReceiptV1 {
                    version: 0,
                    disposition: 0,
                    reserved0: 0,
                    capability: CapToken {
                        res_id: 0,
                        rights: 0,
                        mac: 0,
                    },
                })
            }; DEVICES * PAGES],
            outputs: [const {
                Mutex::new(CapToken {
                    res_id: 0,
                    rights: 0,
                    mac: 0,
                })
            }; DEVICES],
            audit_output: Mutex::new([0; a::NormalDmaAudit::WIRE_BYTES]),
        }
    }
    fn begin(&self, index: usize) -> Result<(), isize> {
        let mut s = self.state.lock();
        if s.pending.is_some() || s.statuses[index].is_some() {
            return Err(-abi::errno::EBUSY);
        }
        s.pending = Some(index as u32);
        Ok(())
    }
    fn finish(&self, index: usize, status: isize) -> Result<(), isize> {
        let mut s = self.state.lock();
        s.statuses[index] = Some(status);
        if status != 0 {
            return Err(status);
        }
        s.pending = None;
        Ok(())
    }
    fn execute(&self, scope: PreparedScope, io: &mut impl Io) -> Result<(), isize> {
        let rights = abi::syscall::UnmappedRamModeV1::Shared.rights();
        for device in 0..DEVICES {
            self.begin(device)?;
            let allocated = io.allocate(PAGES);
            self.state.lock().allocations[device] = Some(allocated);
            self.state.lock().statuses[device] = Some(if allocated < 0 { allocated } else { 0 });
            let first = u32::try_from(allocated)
                .ok()
                .filter(|v| {
                    *v > 0
                        && v.checked_add(PAGES as u32 - 1)
                            .is_some_and(|last| last >> 28 == 0)
                })
                .ok_or(-abi::errno::EIO)?;
            if device != 0
                && self.state.lock().allocations[..device]
                    .iter()
                    .flatten()
                    .any(|old| {
                        (*old as u64) < u64::from(first) + PAGES as u64
                            && u64::from(first) < (*old as u64) + PAGES as u64
                    })
            {
                return Err(-abi::errno::EIO);
            }
            self.finish(device, 0)?;
            for page in 0..PAGES {
                let n = device * PAGES + page;
                self.begin(2 + n)?;
                let mut out = self.claims[n].lock();
                let result = io.claim(first + page as u32, rights, &mut out);
                self.state.lock().statuses[2 + n] = Some(result);
                if result != 0
                    || out.validate() != Ok(ClaimDispositionV1::AlreadyOwnedByCaller)
                    || out.capability.res_id != first + page as u32
                    || out.capability.rights != rights
                    || out.capability.mac == 0
                {
                    return Err(-abi::errno::EIO);
                }
                self.pages[device].lock().0[page] = out.capability;
                self.state.lock().pending = None;
            }
            let pages = self.pages[device].lock();
            let request = c::DmaRegistrationRequestV2::new(
                scope.bindings[device],
                pages.0.as_ptr() as u64,
                PAGES as u32,
            );
            if !request.canonical() {
                return Err(-abi::errno::EINVAL);
            }
            self.state.lock().requests[device] = Some(request);
            self.begin(10 + device)?;
            let mut cap = self.outputs[device].lock();
            let status = io.register(&request, &mut cap);
            self.state.lock().statuses[10 + device] = Some(status);
            if status != 0
                || cap.res_id >> 28 != u32::from(abi::capability::DMA_REGION_RESOURCE_TYPE_V1)
                || cap.mac == 0
                || cap.rights != (Rights::R | Rights::W | Rights::M | Rights::D | Rights::S).bits()
            {
                return Err(-abi::errno::EIO);
            }
            self.state.lock().pending = None;
        }
        for device in 0..DEVICES {
            self.begin(12 + device)?;
            let cap = *self.outputs[device].lock();
            let status = io.revoke(&cap);
            self.finish(12 + device, status)?;
            for page in 0..PAGES {
                let n = 14 + device * PAGES + page;
                self.begin(n)?;
                let cap = self.pages[device].lock().0[page];
                let status = io.revoke(&cap);
                self.finish(n, status)?;
            }
        }
        Ok(())
    }
    pub(super) fn run(
        &self,
        pid: u32,
        scope: PreparedScope,
        receipt: a::CommitReceipt,
        io: &mut impl Io,
    ) -> Result<(), isize> {
        {
            let mut s = self.state.lock();
            if s.started
                // The inputs run normal DMA; a GPU and a block device may follow.
                || !(DEVICES..=FULL_COHORT).contains(&scope.binding_count)
                || !receipt.valid()
                || receipt.nonce != scope.nonce
                || receipt.backend != scope.incarnation
            {
                return Err(-abi::errno::EINVAL);
            }
            if !c::dma_binding_selector_v2_canonical(scope.root)
                || scope.bindings[..scope.binding_count]
                    .iter()
                    .enumerate()
                    .any(|(i, b)| {
                        !c::dma_binding_selector_v2_canonical(*b)
                            || b.res_id == scope.root.res_id
                            || scope.bindings[..i].iter().any(|old| old.res_id == b.res_id)
                    })
            {
                return Err(-abi::errno::EINVAL);
            }
            s.started = true;
        }
        let effect = self.execute(scope, io);
        let request = a::Request {
            operation: a::OBSERVE_NORMAL_DMA,
            ..a::Request::abort(scope.root, scope.nonce)
        };
        self.state.lock().audit_request = Some(request);
        let mut bytes = self.audit_output.lock();
        let status = io.audit(&request, &mut bytes);
        self.state.lock().audit_status = Some(status);
        let audit = a::NormalDmaAudit::decode(&bytes[..]);
        if let Some(audit) = audit.filter(|v| {
            status == 0
                && v.nonce == receipt.nonce
                && v.backend == receipt.backend
                && v.domain_epoch == receipt.domain_epoch
                && v.owner_pid == pid
                && v.root_resource == scope.root.res_id
        }) {
            self.state.lock().audit = Some(audit);
        }
        effect?;
        let audit = self.state.lock().audit.ok_or(-abi::errno::EIO)?;
        if status != 0 || !audit.complete() || audit.count != DEVICES as u32 {
            return Err(-abi::errno::EIO);
        }
        for device in 0..DEVICES {
            let cap = *self.outputs[device].lock();
            let allocation = self.state.lock().allocations[device].ok_or(-abi::errno::EIO)?;
            if audit.records[..DEVICES]
                .iter()
                .filter(|r| {
                    r.binding_resource == scope.bindings[device].res_id
                        && r.owner_pid == pid
                        && r.dma_resource == cap.res_id
                        && r.pfn == allocation as u64
                        && r.page_count == PAGES as u32
                        && r.facts == a::NORMAL_COMPLETE
                })
                .count()
                != 1
            {
                return Err(-abi::errno::EIO);
            }
        }
        self.state.lock().finished = true;
        Ok(())
    }
    pub(super) fn finished(&self) -> bool {
        self.state.lock().finished
    }
    pub(super) fn audit(&self) -> Option<a::NormalDmaAudit> {
        self.state.lock().audit
    }
    pub(super) fn failure_detail(&self) -> (u32, Option<i64>, u32) {
        let s = self.state.lock();
        (
            s.pending.map_or(0, |n| n + 1),
            s.pending
                .and_then(|n| {
                    if n < 2 {
                        s.allocations[n as usize]
                    } else {
                        s.statuses[n as usize]
                    }
                })
                .or(s.audit_status)
                .map(|n| n as i64),
            s.statuses.iter().flatten().count() as u32,
        )
    }
}
#[cfg(all(target_arch = "aarch64", target_os = "none"))]
impl Io for endpoint_ram::Native {
    fn register(&mut self, request: &c::DmaRegistrationRequestV2, output: &mut CapToken) -> isize {
        unsafe {
            kagiroi_rt::sys::raw_syscall3(
                abi::syscall::SYS_EXO_REGISTER_DMA_V2,
                request as *const _ as usize,
                output as *mut _ as usize,
                0,
            )
        }
    }
    fn audit(
        &mut self,
        request: &a::Request,
        output: &mut [u8; a::NormalDmaAudit::WIRE_BYTES],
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
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec::Vec;
    fn scope() -> PreparedScope {
        let mut bindings = [CapToken::default(); a::MAX_BINDINGS];
        for (i, b) in bindings[..2].iter_mut().enumerate() {
            *b = CapToken {
                res_id: 0xf0000002 + i as u32,
                rights: c::RIGHTS,
                mac: 3,
            };
        }
        PreparedScope {
            root: CapToken {
                res_id: 0xf0000001,
                rights: c::RIGHTS,
                mac: 2,
            },
            nonce: 7,
            incarnation: 4,
            bindings,
            binding_count: 2,
        }
    }
    fn receipt() -> a::CommitReceipt {
        a::CommitReceipt {
            nonce: 7,
            backend: 4,
            domain_epoch: 7,
            evidence_digest: [1; 32],
            final_journal_digest: [2; 32],
        }
    }
    struct Model {
        audit: a::NormalDmaAudit,
        allocs: usize,
        calls: Vec<u32>,
        fail: Option<usize>,
        panic: bool,
        foreign: bool,
        allocation_result: Option<isize>,
    }
    impl Model {
        fn new() -> Self {
            Self {
                audit: a::NormalDmaAudit {
                    nonce: 7,
                    backend: 4,
                    domain_epoch: 7,
                    owner_pid: 1,
                    root_resource: 0xf0000001,
                    ..Default::default()
                },
                allocs: 0,
                calls: Vec::new(),
                fail: None,
                panic: false,
                foreign: false,
                allocation_result: None,
            }
        }
    }
    impl endpoint_ram::Io for Model {
        fn allocate(&mut self, count: usize) -> isize {
            assert_eq!(count, 4);
            self.calls.push(1);
            if let Some(v) = self.allocation_result {
                return v;
            }
            let first = 0x200 + self.allocs * 4;
            self.allocs += 1;
            first as isize
        }
        fn claim(&mut self, resource: u32, rights: u32, out: &mut ClaimReceiptV1) -> isize {
            self.calls.push(2);
            *out = ClaimReceiptV1::new(
                CapToken {
                    res_id: resource,
                    rights,
                    mac: 1,
                },
                ClaimDispositionV1::AlreadyOwnedByCaller,
            );
            0
        }
        fn project(&mut self, _: &CapToken, _: u64) -> isize {
            panic!("no CPU map")
        }
        fn mapping(
            &mut self,
            _: &a::MappingRequest,
            _: &mut [u8; a::MappingReply::WIRE_BYTES],
        ) -> isize {
            panic!("no candidate mapping")
        }
        fn cpu_mapping(
            &mut self,
            _: &super::super::endpoint_cpu_mapping::Request,
            _: &mut abi::maptx::MapTxResultV1,
        ) -> isize {
            panic!("no CPU map")
        }
        fn revoke(&mut self, cap: &CapToken) -> isize {
            self.calls.push(4);
            if cap.res_id >> 28 == 4 {
                let n = (cap.res_id & 0xffff) as usize;
                let r = &mut self.audit.records[n];
                r.unmap_sequence = 20 + n as u64;
                r.unmap_digest = [4; 32];
                r.facts |= a::NORMAL_UNMAP_ACK | a::NORMAL_CAP_RETIRED;
            }
            0
        }
    }
    impl Io for Model {
        fn register(&mut self, r: &c::DmaRegistrationRequestV2, out: &mut CapToken) -> isize {
            self.calls.push(3);
            assert!(r.canonical());
            assert_eq!(r.page_caps_ptr % 8, 0);
            let n = self.audit.count as usize;
            if self.panic {
                panic!("syscall interrupted");
            }
            if self.fail == Some(n) {
                return -abi::errno::EPERM;
            }
            let pages =
                unsafe { core::slice::from_raw_parts(r.page_caps_ptr as *const CapToken, 4) };
            assert!(pages.windows(2).all(|p| p[0].res_id + 1 == p[1].res_id));
            *out = CapToken {
                res_id: 0x40000000 + n as u32,
                rights: (Rights::R | Rights::W | Rights::M | Rights::D | Rights::S).bits(),
                mac: 8,
            };
            self.audit.records[n] = a::NormalDmaRecord {
                binding_resource: r.binding.res_id,
                owner_pid: 1,
                domain: 1 + n as u32,
                page_count: 4,
                binding_incarnation: 11 + n as u64,
                domain_generation: 2,
                mapping_generation: 30 + n as u64,
                iova: u64::from(pages[0].res_id) * 4096,
                pfn: u64::from(pages[0].res_id),
                map_sequence: 10 + n as u64,
                unmap_sequence: 0,
                dma_resource: out.res_id,
                facts: a::NORMAL_MAP_ACK | a::NORMAL_CAP_PUBLISHED,
                map_digest: [3; 32],
                unmap_digest: [0; 32],
            };
            self.audit.count += 1;
            0
        }
        fn audit(
            &mut self,
            r: &a::Request,
            out: &mut [u8; a::NormalDmaAudit::WIRE_BYTES],
        ) -> isize {
            self.calls.push(5);
            assert!(r.canonical());
            assert_eq!(r.operation, a::OBSERVE_NORMAL_DMA);
            if self.foreign {
                self.audit.backend += 1;
            }
            *out = self.audit.encode();
            0
        }
    }
    #[test]
    fn full_three_member_scope_keeps_input_two_operations_and_rejects_invalid_unselected_member_before_effect()
     {
        let mut scope = scope();
        scope.binding_count = 3;
        scope.bindings[2] = CapToken {
            res_id: 0xf0000004,
            rights: c::RIGHTS,
            mac: 4,
        };
        let owner = Owner::new();
        let mut io = Model::new();
        owner.run(1, scope, receipt(), &mut io).unwrap();
        assert_eq!(owner.audit().unwrap().count, 2);
        assert_eq!(io.calls.iter().filter(|value| **value == 3).count(), 2);
        for invalid in [CapToken::default(), scope.bindings[0], scope.root] {
            let owner = Owner::new();
            let mut io = Model::new();
            scope.bindings[2] = invalid;
            assert!(owner.run(1, scope, receipt(), &mut io).is_err());
            assert!(io.calls.is_empty());
        }
    }
    #[test]
    fn full_cohort_with_gpu_block_and_network_keeps_input_operations_and_refuses_a_sixth_member() {
        let mut scope = scope();
        for (slot, n) in [(2, 4u32), (3, 5), (4, 6)] {
            scope.bindings[slot] = CapToken {
                res_id: 0xf0000000 | n,
                rights: c::RIGHTS,
                mac: n as u64,
            };
        }
        scope.binding_count = FULL_COHORT;
        let owner = Owner::new();
        let mut io = Model::new();
        owner.run(1, scope, receipt(), &mut io).unwrap();
        assert_eq!(owner.audit().unwrap().count, 2);
        assert_eq!(io.calls.iter().filter(|value| **value == 3).count(), 2);
        scope.bindings[FULL_COHORT] = CapToken {
            res_id: 0xf0000007,
            rights: c::RIGHTS,
            mac: 6,
        };
        scope.binding_count = FULL_COHORT + 1;
        let owner = Owner::new();
        let mut io = Model::new();
        assert!(owner.run(1, scope, receipt(), &mut io).is_err());
        assert!(io.calls.is_empty());
    }
    #[test]
    fn canonical_two_binding_registration_exact_retirement_and_no_replay() {
        let o = Owner::new();
        let mut m = Model::new();
        assert_eq!(o.run(1, scope(), receipt(), &mut m), Ok(()));
        assert!(o.audit().unwrap().complete());
        assert!(o.finished());
        assert_eq!(m.calls.iter().filter(|v| **v == 3).count(), 2);
        assert_eq!(m.calls.iter().filter(|v| **v == 4).count(), 10);
        let calls = m.calls.len();
        assert!(o.run(1, scope(), receipt(), &mut m).is_err());
        assert_eq!(m.calls.len(), calls);
    }
    #[test]
    fn register_failure_preserves_committed_prefix_partial_audit_and_live_owners() {
        let o = Owner::new();
        let mut m = Model::new();
        m.fail = Some(1);
        assert!(o.run(1, scope(), receipt(), &mut m).is_err());
        assert_eq!(o.failure_detail().0, 12);
        assert_eq!(o.failure_detail().1, Some(-abi::errno::EPERM as i64));
        let a = o.audit().unwrap();
        assert!(a.valid());
        assert!(!a.complete());
        assert_eq!(a.count, 1);
        assert!(!m.calls.contains(&4));
        assert_eq!(m.calls.last(), Some(&5));
        assert!(!o.finished());
    }
    #[test]
    fn allocation_failure_retains_raw_value_even_after_audit_succeeds() {
        for value in [-abi::errno::ENOMEM, 0, 0x10000000] {
            let o = Owner::new();
            let mut m = Model::new();
            m.allocation_result = Some(value);
            assert!(o.run(1, scope(), receipt(), &mut m).is_err());
            assert_eq!(o.failure_detail().0, 1);
            assert_eq!(o.failure_detail().1, Some(value as i64));
            assert_eq!(m.calls, alloc::vec![1, 5]);
            assert_eq!(o.audit().unwrap().count, 0);
        }
    }
    #[test]
    fn interrupted_or_foreign_result_never_replays_and_wrong_cohort_is_rejected() {
        let o = Owner::new();
        let mut m = Model::new();
        m.panic = true;
        assert!(
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| o.run(
                1,
                scope(),
                receipt(),
                &mut m
            )))
            .is_err()
        );
        assert_eq!(o.failure_detail().0, 11);
        let calls = m.calls.len();
        assert!(o.run(1, scope(), receipt(), &mut m).is_err());
        assert_eq!(m.calls.len(), calls);
        let o = Owner::new();
        let mut m = Model::new();
        m.foreign = true;
        assert!(o.run(1, scope(), receipt(), &mut m).is_err());
        assert!(o.audit().is_none());
        let o = Owner::new();
        let mut m = Model::new();
        let mut s = scope();
        s.bindings[1] = s.bindings[0];
        assert!(o.run(1, s, receipt(), &mut m).is_err());
        assert!(m.calls.is_empty());
    }
}
