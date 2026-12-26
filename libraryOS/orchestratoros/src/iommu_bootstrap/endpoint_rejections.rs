//! Six retained calls to the real mapping entry. No result is synthesized.
use super::{
    endpoint_activation::PreparedScope,
    endpoint_class::{FULL_COHORT, INPUT},
    endpoint_ram,
};
use abi::{
    capability::{CapToken, ClaimDispositionV1, ClaimReceiptV1},
    iommu_activation as a,
};
use spin::Mutex;

pub(super) trait Io: endpoint_ram::Io {
    fn restricted_allocate(&mut self) -> isize;
    fn audit(
        &mut self,
        request: &a::Request,
        output: &mut [u8; a::RejectionAudit::WIRE_BYTES],
    ) -> isize;
}
struct State {
    started: bool,
    pending: Option<usize>,
    scope: Option<PreparedScope>,
    mapping: Option<CapToken>,
    requests: [Option<a::MappingRequest>; 6],
    statuses: [Option<isize>; 6],
    allocation: Option<isize>,
    claim_status: Option<isize>,
    revoke_status: Option<isize>,
    audit_request: Option<a::Request>,
    audit_status: Option<isize>,
    audit: Option<a::RejectionAudit>,
}
#[repr(C, align(8))]
struct PageTokens([CapToken; 2]);
pub(super) struct Owner {
    state: Mutex<State>,
    pages: [Mutex<PageTokens>; 6],
    outputs: [Mutex<[u8; a::MappingReply::WIRE_BYTES]>; 6],
    claim: Mutex<ClaimReceiptV1>,
    audit_output: Mutex<[u8; a::RejectionAudit::WIRE_BYTES]>,
}
impl Owner {
    pub(super) const fn new() -> Self {
        Self {
            state: Mutex::new(State {
                started: false,
                pending: None,
                scope: None,
                mapping: None,
                requests: [None; 6],
                statuses: [None; 6],
                allocation: None,
                claim_status: None,
                revoke_status: None,
                audit_request: None,
                audit_status: None,
                audit: None,
            }),
            pages: [const {
                Mutex::new(PageTokens(
                    [CapToken {
                        res_id: 0,
                        rights: 0,
                        mac: 0,
                    }; 2],
                ))
            }; 6],
            outputs: [const { Mutex::new([0; a::MappingReply::WIRE_BYTES]) }; 6],
            claim: Mutex::new(ClaimReceiptV1 {
                version: 0,
                disposition: 0,
                reserved0: 0,
                capability: CapToken {
                    res_id: 0,
                    rights: 0,
                    mac: 0,
                },
            }),
            audit_output: Mutex::new([0; a::RejectionAudit::WIRE_BYTES]),
        }
    }
    fn call(&self, slot: usize, request: a::MappingRequest, io: &mut impl Io) -> Result<(), isize> {
        {
            let mut s = self.state.lock();
            if s.pending.is_some() || s.requests[slot].is_some() {
                return Err(-abi::errno::EBUSY);
            }
            s.requests[slot] = Some(request);
            s.pending = Some(slot);
        }
        let mut output = self.outputs[slot].lock();
        let status = io.mapping(&request, &mut output);
        let mut s = self.state.lock();
        s.statuses[slot] = Some(status);
        let expected = if slot == 4 {
            -abi::errno::EINVAL
        } else {
            -abi::errno::EPERM
        };
        if status != expected || output.iter().any(|v| *v != 0) {
            return Err(-abi::errno::EIO);
        }
        s.pending = None;
        Ok(())
    }
    pub(super) fn before(
        &self,
        scope: PreparedScope,
        mapping: a::MappingReply,
        noncontiguous: [CapToken; 2],
        io: &mut impl Io,
    ) -> Result<(), isize> {
        {
            let mut s = self.state.lock();
            // Every cohort shape: the inputs, then an optional GPU and an
            // optional block device. The calls name the two inputs only.
            if s.started || !(INPUT.count..=FULL_COHORT).contains(&scope.binding_count) {
                return Err(-abi::errno::EBUSY);
            }
            if !abi::iommu_control::dma_binding_selector_v2_canonical(scope.root)
                || scope.bindings[..scope.binding_count]
                    .iter()
                    .enumerate()
                    .any(|(i, cap)| {
                        !abi::iommu_control::dma_binding_selector_v2_canonical(*cap)
                            || cap.res_id == scope.root.res_id
                            || scope.bindings[..i]
                                .iter()
                                .any(|old| old.res_id == cap.res_id)
                    })
            {
                return Err(-abi::errno::EINVAL);
            }
            s.started = true;
            s.scope = Some(scope);
            s.mapping = Some(mapping.mapping);
        }
        let stale = scope.nonce.checked_add(1).ok_or(-abi::errno::EINVAL)?;
        self.call(
            0,
            a::MappingRequest::terminal(
                a::UNMAP,
                scope.root,
                stale,
                scope.bindings[0],
                mapping.mapping,
            ),
            io,
        )?;
        self.call(
            1,
            a::MappingRequest::terminal(
                a::UNMAP,
                scope.root,
                scope.nonce,
                scope.bindings[1],
                mapping.mapping,
            ),
            io,
        )?;
        // The SharedData token is authentic but lacks M. Its allocation/claim
        // and later revoke are separate effects, outside mapping observations.
        self.state.lock().pending = Some(6);
        let allocated = io.restricted_allocate();
        self.state.lock().allocation = Some(allocated);
        let resource = u32::try_from(allocated)
            .ok()
            .filter(|r| *r != 0 && *r >> 28 == 0)
            .ok_or(-abi::errno::EIO)?;
        let rights = abi::syscall::UnmappedRamModeV1::SharedData.rights();
        let mut claim = self.claim.lock();
        let status = io.claim(resource, rights, &mut claim);
        self.state.lock().claim_status = Some(status);
        if status != 0
            || claim.validate() != Ok(ClaimDispositionV1::AlreadyOwnedByCaller)
            || claim.capability.res_id != resource
            || claim.capability.rights != rights
        {
            return Err(-abi::errno::EIO);
        }
        let restricted = claim.capability;
        drop(claim);
        self.state.lock().pending = None;
        {
            let mut pages = self.pages[2].lock();
            pages.0[0] = restricted;
            let request = a::MappingRequest::map(
                scope.root,
                scope.nonce,
                scope.bindings[0],
                pages.0.as_ptr() as u64,
                1,
            );
            self.call(2, request, io)?;
        }
        self.state.lock().pending = Some(7);
        let status = io.revoke(&restricted);
        self.state.lock().revoke_status = Some(status);
        if status != 0 {
            return Err(-abi::errno::EIO);
        }
        self.state.lock().pending = None;
        {
            let mut pages = self.pages[3].lock();
            pages.0[0] = noncontiguous[0];
            pages.0[0].mac ^= 1;
            let request = a::MappingRequest::map(
                scope.root,
                scope.nonce,
                scope.bindings[0],
                pages.0.as_ptr() as u64,
                1,
            );
            self.call(3, request, io)?;
        }
        {
            let mut pages = self.pages[4].lock();
            pages.0 = noncontiguous;
            let request = a::MappingRequest::map(
                scope.root,
                scope.nonce,
                scope.bindings[0],
                pages.0.as_ptr() as u64,
                2,
            );
            self.call(4, request, io)?;
        }
        Ok(())
    }
    pub(super) fn after(
        &self,
        scope: PreparedScope,
        mapping: a::MappingReply,
        io: &mut impl Io,
    ) -> Result<(), isize> {
        {
            let s = self.state.lock();
            if s.pending.is_some()
                || s.statuses[..5].iter().any(Option::is_none)
                || s.scope.is_none_or(|old| {
                    old.root != scope.root
                        || old.nonce != scope.nonce
                        || old.incarnation != scope.incarnation
                })
                || s.mapping != Some(mapping.mapping)
            {
                return Err(-abi::errno::EBUSY);
            }
        }
        self.call(
            5,
            a::MappingRequest::terminal(
                a::UNMAP,
                scope.root,
                scope.nonce,
                scope.bindings[0],
                mapping.mapping,
            ),
            io,
        )?;
        let request = a::Request {
            operation: a::OBSERVE_REJECTIONS,
            ..a::Request::abort(scope.root, scope.nonce)
        };
        {
            let mut s = self.state.lock();
            if s.audit_request.is_some() {
                return Err(-abi::errno::EBUSY);
            }
            s.audit_request = Some(request);
            s.pending = Some(8);
        }
        let mut bytes = self.audit_output.lock();
        let status = io.audit(&request, &mut bytes);
        self.state.lock().audit_status = Some(status);
        let audit = a::RejectionAudit::decode(&bytes[..]).ok_or(-abi::errno::EIO)?;
        if status != 0
            || !audit.complete()
            || audit.nonce != scope.nonce
            || audit.backend != scope.incarnation
            || audit.records[..6]
                .iter()
                .map(|r| r.kind)
                .ne([1, 2, 4, 5, 6, 3])
        {
            return Err(-abi::errno::EIO);
        }
        let mut s = self.state.lock();
        s.audit = Some(audit);
        s.pending = None;
        Ok(())
    }
    pub(super) fn failure_detail(&self) -> (u32, Option<i64>, u32) {
        let s = self.state.lock();
        let status = match s.pending {
            Some(n @ 0..=5) => s.statuses[n],
            Some(6) => s.claim_status.or(s.allocation),
            Some(7) => s.revoke_status,
            Some(8) => s.audit_status,
            _ => None,
        };
        (
            s.pending.map_or(0, |n| n as u32 + 1),
            status.map(|n| n as i64),
            s.requests.iter().flatten().count() as u32,
        )
    }
    pub(super) fn audit(&self) -> Option<a::RejectionAudit> {
        self.state.lock().audit
    }
}
#[cfg(all(target_arch = "aarch64", target_os = "none"))]
impl Io for endpoint_ram::Native {
    fn restricted_allocate(&mut self) -> isize {
        unsafe {
            kagiroi_rt::sys::raw_syscall3(
                abi::syscall::SYS_EXO_ALLOC_UNMAPPED_RAM_V1,
                1,
                abi::syscall::UnmappedRamModeV1::SharedData as usize,
                0,
            )
        }
    }
    fn audit(
        &mut self,
        request: &a::Request,
        output: &mut [u8; a::RejectionAudit::WIRE_BYTES],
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
    #[derive(Default)]
    struct Model {
        calls: Vec<a::MappingRequest>,
        fail: Option<usize>,
        dirty_output: bool,
        foreign_audit: bool,
    }
    impl endpoint_ram::Io for Model {
        fn allocate(&mut self, _: usize) -> isize {
            panic!("unused allocation path")
        }
        fn claim(&mut self, r: u32, rights: u32, out: &mut ClaimReceiptV1) -> isize {
            *out = ClaimReceiptV1::new(
                CapToken {
                    res_id: r,
                    rights,
                    mac: 17,
                },
                ClaimDispositionV1::AlreadyOwnedByCaller,
            );
            0
        }
        fn project(&mut self, _: &CapToken, _: u64) -> isize {
            panic!("no CPU mapping")
        }
        fn mapping(
            &mut self,
            r: &a::MappingRequest,
            out: &mut [u8; a::MappingReply::WIRE_BYTES],
        ) -> isize {
            assert!(
                r.canonical(),
                "retained request must satisfy the real ABI entry"
            );
            assert_eq!(r.page_caps_ptr % 8, 0);
            let n = self.calls.len();
            self.calls.push(*r);
            if self.fail == Some(n) {
                return -abi::errno::EIO;
            }
            if self.dirty_output {
                out[0] = 1;
            }
            if n == 4 {
                -abi::errno::EINVAL
            } else {
                -abi::errno::EPERM
            }
        }
        fn cpu_mapping(
            &mut self,
            _: &super::super::endpoint_cpu_mapping::Request,
            _: &mut abi::maptx::MapTxResultV1,
        ) -> isize {
            panic!("no CPU mapping")
        }
        fn revoke(&mut self, _: &CapToken) -> isize {
            0
        }
    }
    impl Io for Model {
        fn restricted_allocate(&mut self) -> isize {
            0x2000
        }
        fn audit(
            &mut self,
            r: &a::Request,
            out: &mut [u8; a::RejectionAudit::WIRE_BYTES],
        ) -> isize {
            let mut audit = a::RejectionAudit {
                nonce: r.nonce,
                backend: 7,
                count: 6,
                mask: 63,
                ..Default::default()
            };
            for (i, kind) in [1, 2, 4, 5, 6, 3].iter().enumerate() {
                audit.records[i] = a::RejectedMapping {
                    kind: *kind,
                    status: if *kind == 6 {
                        -abi::errno::EINVAL as i32
                    } else {
                        -abi::errno::EPERM as i32
                    },
                    operation: self.calls[i].operation,
                    ordinal: i as u32 + 1,
                    request_digest: [i as u8 + 1; 32],
                    unchanged_state_digest: [3; 32],
                };
            }
            if self.foreign_audit {
                audit.nonce += 1;
            }
            *out = audit.encode();
            0
        }
    }
    fn material() -> (PreparedScope, a::MappingReply, [CapToken; 2]) {
        let cap = |n: u32| CapToken {
            res_id: 0xf0000000 | n,
            rights: 3,
            mac: n as u64,
        };
        let mut bindings = [CapToken::default(); a::MAX_BINDINGS];
        bindings[0] = cap(2);
        bindings[1] = cap(3);
        (
            PreparedScope {
                root: cap(1),
                nonce: 17,
                incarnation: 7,
                bindings,
                binding_count: 2,
            },
            a::MappingReply {
                operation: a::MAP,
                nonce: 17,
                backend_incarnation: 7,
                mapping: cap(4),
                iova: 0x100000,
                page_count: 4,
                state: a::MAP,
                command_sequence: 8,
                command_digest: [1; 32],
                mapping_generation: 10,
            },
            [
                CapToken {
                    res_id: 0x1000,
                    rights: 15,
                    mac: 10,
                },
                CapToken {
                    res_id: 0x1002,
                    rights: 15,
                    mac: 12,
                },
            ],
        )
    }
    #[test]
    fn full_three_member_scope_is_retained_and_invalid_third_member_precedes_all_probe_effects() {
        let (mut scope, mapping, pages) = material();
        scope.binding_count = 3;
        scope.bindings[2] = CapToken {
            res_id: 0xf0000005,
            rights: 3,
            mac: 5,
        };
        let owner = Owner::new();
        let mut io = Model::default();
        owner.before(scope, mapping, pages, &mut io).unwrap();
        assert_eq!(owner.state.lock().scope.unwrap().binding_count, 3);
        owner.after(scope, mapping, &mut io).unwrap();
        assert!(owner.audit().unwrap().complete());
        for invalid in [CapToken::default(), scope.bindings[0], scope.root] {
            let owner = Owner::new();
            let mut io = Model::default();
            scope.bindings[2] = invalid;
            assert!(owner.before(scope, mapping, pages, &mut io).is_err());
            assert!(io.calls.is_empty());
            assert!(!owner.state.lock().started);
        }
    }
    #[test]
    fn full_cohort_with_gpu_block_and_network_is_retained_and_a_sixth_member_is_refused() {
        let (mut scope, mapping, pages) = material();
        for (slot, n) in [(2, 5u32), (3, 6), (4, 7)] {
            scope.bindings[slot] = CapToken {
                res_id: 0xf0000000 | n,
                rights: 3,
                mac: n as u64,
            };
        }
        scope.binding_count = FULL_COHORT;
        let owner = Owner::new();
        let mut io = Model::default();
        owner.before(scope, mapping, pages, &mut io).unwrap();
        owner.after(scope, mapping, &mut io).unwrap();
        assert!(owner.audit().unwrap().complete());
        assert_eq!(io.calls.len(), 6);
        scope.bindings[FULL_COHORT] = CapToken {
            res_id: 0xf0000008,
            rights: 3,
            mac: 7,
        };
        scope.binding_count = FULL_COHORT + 1;
        let owner = Owner::new();
        let mut io = Model::default();
        assert_eq!(
            owner.before(scope, mapping, pages, &mut io),
            Err(-abi::errno::EBUSY)
        );
        assert!(io.calls.is_empty());
        assert!(!owner.state.lock().started);
    }
    #[test]
    fn rejection_calls_are_retained_once_and_real_statuses_match_complete_audit() {
        let o = Owner::new();
        let mut io = Model::default();
        let (s, m, p) = material();
        o.before(s, m, p, &mut io).unwrap();
        assert_eq!(io.calls.len(), 5);
        assert!(o.audit().is_none());
        o.after(s, m, &mut io).unwrap();
        assert_eq!(io.calls.len(), 6);
        assert!(o.audit().unwrap().complete());
        assert!(o.after(s, m, &mut io).is_err());
        assert!(o.before(s, m, p, &mut io).is_err());
        assert_eq!(io.calls.len(), 6);
    }
    #[test]
    fn unknown_or_dirty_output_stops_effects_and_prevents_replay() {
        for n in 0..5 {
            let o = Owner::new();
            let mut io = Model {
                fail: Some(n),
                ..Default::default()
            };
            let (s, m, p) = material();
            assert!(o.before(s, m, p, &mut io).is_err());
            assert_eq!(io.calls.len(), n + 1);
            assert!(o.before(s, m, p, &mut io).is_err());
            assert!(o.after(s, m, &mut io).is_err());
            assert_eq!(io.calls.len(), n + 1);
        }
        let o = Owner::new();
        let mut io = Model {
            dirty_output: true,
            ..Default::default()
        };
        let (s, m, p) = material();
        assert!(o.before(s, m, p, &mut io).is_err());
        assert_eq!(io.calls.len(), 1);
        assert_eq!(o.failure_detail().0, 1);
    }
    #[test]
    fn foreign_kernel_audit_cannot_be_published() {
        let o = Owner::new();
        let mut io = Model {
            foreign_audit: true,
            ..Default::default()
        };
        let (s, m, p) = material();
        o.before(s, m, p, &mut io).unwrap();
        assert!(o.after(s, m, &mut io).is_err());
        assert!(o.audit().is_none());
    }
}
