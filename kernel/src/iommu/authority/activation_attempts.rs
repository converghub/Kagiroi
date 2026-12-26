//! Original normal-646 outcomes. Audit metadata never grants mapping authority.
use super::*;
use abi::{iommu_activation as a, proof::Digest256};
use sha2::{Digest, Sha256};
const ATTEMPTS: usize = 64;
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Scope {
    pub pid: u32,
    pub address_root: u64,
    pub address_revision: u64,
    pub nonce: u64,
    pub backend: u64,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Snapshot {
    pub digest: Digest256,
    pub backend: u64,
    pub next_command: u64,
    pub next_object: u32,
}
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct Facts {
    pub nonce_current: bool,
    pub binding_current: bool,
    pub cross_binding: bool,
    pub retired_mapping: bool,
    pub frame_rights_missing: bool,
    pub layout_invalid: bool,
}
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct Capture {
    pub proposal_authenticated: bool,
    pub root_binding_authenticated: bool,
    pub exact_frame_tokens: bool,
}
struct Entry {
    id: u32,
    scope: Scope,
    request: a::MappingRequest,
    request_digest: [u8; 32],
    before: Snapshot,
    facts: Facts,
    after: Option<Snapshot>,
    status: Option<i32>,
}
pub(super) struct Ledger {
    entries: Vec<Entry>,
    pending: Option<u32>,
    audit: a::RejectionAudit,
    invalid: bool,
    poisoned: bool,
    last_failure: Option<a::RejectedMapping>,
}
impl Ledger {
    pub(super) fn new(nonce: u64, backend: u64) -> Result<Self, Error> {
        let mut entries = Vec::new();
        entries
            .try_reserve_exact(ATTEMPTS)
            .map_err(|_| Error::Capacity)?;
        Ok(Self {
            entries,
            pending: None,
            audit: a::RejectionAudit {
                nonce,
                backend,
                ..a::RejectionAudit::default()
            },
            invalid: false,
            poisoned: false,
            last_failure: None,
        })
    }
    pub(super) fn begin(
        &mut self,
        scope: Scope,
        request: a::MappingRequest,
        pages: &[Capability],
        before: Snapshot,
        facts: Facts,
    ) -> Result<u32, Error> {
        if self.pending.is_some() || (self.invalid && request.operation == a::MAP) {
            return Err(Error::Busy);
        }
        if self.entries.len() == ATTEMPTS {
            self.invalid = true;
            self.poisoned = true;
            return Err(Error::Busy);
        }
        if !request.canonical()
            || request.page_count as usize != pages.len()
            || scope.pid == 0
            || scope.nonce != self.audit.nonce
            || scope.backend != self.audit.backend
            || scope.backend != before.backend
            || before.next_command == 0
            || before.digest.is_zero()
        {
            return Err(Error::Permission);
        }
        let id = self.entries.len() as u32 + 1;
        let mut hash = Sha256::new();
        hash.update(b"kagiroi.iommu.normal-mapping-attempt.v2\0");
        for value in [id, scope.pid, request.operation, request.page_count] {
            hash.update(value.to_le_bytes());
        }
        for value in [
            scope.address_root,
            scope.address_revision,
            scope.nonce,
            scope.backend,
            request.nonce,
            request.page_caps_ptr,
        ] {
            hash.update(value.to_le_bytes());
        }
        for cap in [request.root, request.binding, request.mapping]
            .iter()
            .chain(pages.iter())
        {
            hash.update(cap.res_id.to_le_bytes());
            hash.update(cap.rights.to_le_bytes());
            hash.update(cap.mac.to_le_bytes());
        }
        self.entries.push(Entry {
            id,
            scope,
            request,
            request_digest: hash.finalize().into(),
            before,
            facts,
            after: None,
            status: None,
        });
        self.pending = Some(id);
        Ok(id)
    }
    pub(super) fn pending_matches(&self, pid: u32, request: a::MappingRequest) -> bool {
        self.pending
            .and_then(|id| self.entries.get(id as usize - 1))
            .is_some_and(|e| e.scope.pid == pid && e.request == request && e.after.is_none())
    }
    pub(super) fn finish(
        &mut self,
        id: u32,
        scope: Scope,
        after: Snapshot,
        result: Result<(), Error>,
        capture: Capture,
    ) -> Result<(), Error> {
        let Some(index) = id.checked_sub(1) else {
            self.invalid = true;
            self.poisoned = true;
            return Err(Error::HardwareUnknown);
        };
        let Some(entry) = self.entries.get_mut(index as usize) else {
            self.invalid = true;
            self.poisoned = true;
            return Err(Error::HardwareUnknown);
        };
        if self.pending != Some(id)
            || entry.id != id
            || entry.scope != scope
            || entry.after.is_some()
        {
            self.invalid = true;
            self.poisoned = true;
            return Err(Error::HardwareUnknown);
        }
        entry.after = Some(after);
        entry.status = Some(match result {
            Ok(()) => 0,
            Err(Error::Permission) => (-abi::errno::EPERM) as i32,
            Err(Error::Invalid) => (-abi::errno::EINVAL) as i32,
            _ => (-abi::errno::EIO) as i32,
        });
        if after.backend != scope.backend {
            self.invalid = true;
            self.poisoned = true;
            self.last_failure = Some(a::RejectedMapping {
                operation: entry.request.operation,
                status: (-abi::errno::EIO) as i32,
                request_digest: entry.request_digest,
                ..a::RejectedMapping::default()
            });
            return Err(Error::HardwareUnknown);
        }
        if result.is_ok() {
            self.pending = None;
            return Ok(());
        }
        if entry.before != after
            || !matches!(result, Err(Error::Permission | Error::Invalid))
            || self.audit.count == a::REJECTION_CAPACITY as u32
        {
            self.invalid = true;
            self.poisoned = true;
            self.last_failure = Some(a::RejectedMapping {
                operation: entry.request.operation,
                status: (-abi::errno::EIO) as i32,
                request_digest: entry.request_digest,
                ..a::RejectedMapping::default()
            });
            return Err(Error::HardwareUnknown);
        }
        let f = entry.facts;
        let kind = if capture.proposal_authenticated
            && f.binding_current
            && !f.nonce_current
            && result == Err(Error::Permission)
        {
            1
        } else if capture.proposal_authenticated
            && f.binding_current
            && f.nonce_current
            && f.cross_binding
            && result == Err(Error::Permission)
        {
            2
        } else if !capture.proposal_authenticated
            && f.nonce_current
            && f.binding_current
            && capture.root_binding_authenticated
            && f.retired_mapping
            && result == Err(Error::Permission)
        {
            3
        } else if !capture.proposal_authenticated
            && f.nonce_current
            && f.binding_current
            && capture.root_binding_authenticated
            && capture.exact_frame_tokens
            && f.frame_rights_missing
            && result == Err(Error::Permission)
        {
            4
        } else if !capture.proposal_authenticated
            && f.nonce_current
            && f.binding_current
            && capture.root_binding_authenticated
            && entry.request.operation == a::MAP
            && !capture.exact_frame_tokens
            && result == Err(Error::Permission)
        {
            5
        } else if capture.proposal_authenticated
            && f.nonce_current
            && f.binding_current
            && f.layout_invalid
            && result == Err(Error::Invalid)
        {
            6
        } else {
            0
        };
        let slot = self.audit.count as usize;
        self.audit.records[slot] = a::RejectedMapping {
            kind,
            status: entry.status.unwrap(),
            operation: entry.request.operation,
            ordinal: slot as u32 + 1,
            request_digest: entry.request_digest,
            unchanged_state_digest: after.digest.0,
        };
        self.audit.count += 1;
        if kind == 0 || self.audit.mask & (1 << (kind - 1)) != 0 {
            self.invalid = true;
            self.pending = None;
            return Ok(());
        }
        self.audit.mask |= 1 << (kind - 1);
        self.pending = None;
        Ok(())
    }
    pub(super) fn complete_audit(&self) -> Option<a::RejectionAudit> {
        (!self.invalid && self.pending.is_none() && self.audit.complete()).then_some(self.audit)
    }
    pub(super) fn retained_audit(&self) -> a::RejectionAudit {
        let mut audit = self.audit;
        let pending = self
            .pending
            .and_then(|id| self.entries.get(id as usize - 1))
            .filter(|entry| entry.after.is_none())
            .map(|entry| a::RejectedMapping {
                operation: entry.request.operation,
                request_digest: entry.request_digest,
                ..a::RejectedMapping::default()
            });
        if let Some(mut failure) = self.last_failure.or(pending) {
            if audit.count < a::REJECTION_CAPACITY as u32 {
                failure.ordinal = audit.count + 1;
                audit.records[audit.count as usize] = failure;
                audit.count += 1;
            }
        }
        audit
    }
    pub(super) fn can_abort(&self) -> bool {
        !self.poisoned && self.pending.is_none()
    }
}

#[cfg(all(target_arch = "aarch64", not(test)))]
pub(super) struct Attempt {
    id: u32,
    scope: Scope,
    request: a::MappingRequest,
    address: crate::proc::execution_address_identity::ProcExecutionAddressIdentityPinV1,
}
#[cfg(all(target_arch = "aarch64", not(test)))]
impl<H: Hardware> Runtime<H> {
    pub(super) fn operational_snapshot(&self) -> Result<Snapshot, Error> {
        let (backend, next) = self
            .hardware
            .endpoint_command_context()
            .ok_or(Error::HardwareUnknown)?;
        if self.invalidated {
            return Err(Error::HardwareUnknown);
        }
        let next_object = NEXT_OBJECT.load(Ordering::Acquire);
        let mut hash = Sha256::new();
        hash.update(b"kagiroi.iommu.operational-state.v2\0");
        for n in [
            next_object,
            self.next_domain.map_or(0, NonZeroU32::get),
            self.domain_end,
            self.objects.len() as u32,
        ] {
            hash.update(n.to_le_bytes());
        }
        for n in [
            backend.get(),
            next.get(),
            self.next_activation.map_or(0, NonZeroU64::get),
            self.next_probe.map_or(0, NonZeroU64::get),
        ] {
            hash.update(n.to_le_bytes());
        }
        for object in &self.objects {
            let owner = object.owner();
            hash.update(object.kind().to_le_bytes());
            hash.update(owner.cap.res_id.to_le_bytes());
            hash.update(owner.cap.rights.to_le_bytes());
            hash.update(owner.cap.mac.to_le_bytes());
            hash.update(owner.authority.incarnation.to_le_bytes());
            hash.update(owner.authority.meta.owner.to_le_bytes());
            hash.update(owner.authority.meta.generation.to_le_bytes());
            hash.update([u8::from(owner.publication.is_some())]);
            match object {
                Object::Endpoint {
                    index,
                    cpu_active,
                    binding,
                    quarantined,
                    ..
                } => {
                    hash.update((*index as u64).to_le_bytes());
                    hash.update(binding.unwrap_or(0).to_le_bytes());
                    hash.update([u8::from(*cpu_active), u8::from(*quarantined)]);
                }
                Object::Domain(d) => {
                    hash.update(d.identity().domain_id().to_le_bytes());
                    hash.update(d.identity().generation().get().to_le_bytes());
                    hash.update((d.bindings as u64).to_le_bytes());
                    hash.update([u8::from(d.quarantined), u8::from(d.used)]);
                }
                Object::Binding {
                    endpoint_res,
                    domain_res,
                    domain,
                    endpoint,
                    endpoint_generation,
                    attached,
                    quarantined,
                    ..
                } => {
                    for n in [*endpoint_res, *domain_res, domain.domain_id(), *endpoint] {
                        hash.update(n.to_le_bytes());
                    }
                    hash.update(domain.generation().get().to_le_bytes());
                    hash.update(endpoint_generation.get().to_le_bytes());
                    hash.update([u8::from(*attached), u8::from(*quarantined)]);
                }
                Object::Mapping {
                    binding_res,
                    identity,
                    mapped,
                    quarantined,
                    ..
                } => {
                    hash.update(binding_res.to_le_bytes());
                    hash.update(identity.domain().domain_id().to_le_bytes());
                    for n in [
                        identity.domain().generation().get(),
                        identity.mapping_generation().get(),
                        identity.iova(),
                        identity.pfn(),
                        identity.page_count(),
                    ] {
                        hash.update(n.to_le_bytes());
                    }
                    hash.update(identity.perm().bits().to_le_bytes());
                    hash.update([u8::from(*mapped), u8::from(*quarantined)]);
                }
                Object::Root(_) => {}
            }
        }
        let c = self.activation.as_ref().ok_or(Error::Permission)?;
        hash.update((c.mappings.len() as u32).to_le_bytes());
        hash.update((c.devices.len() as u32).to_le_bytes());
        Ok(Snapshot {
            digest: Digest256::from_bytes(hash.finalize().into()),
            backend: backend.get(),
            next_command: next.get(),
            next_object,
        })
    }
    fn start_attempt(
        &mut self,
        pid: u32,
        request: a::MappingRequest,
        pages: &[Capability],
        guard: &IommuCapControlV2,
        address: crate::proc::execution_address_identity::ProcExecutionAddressIdentityPinV1,
    ) -> Result<Attempt, Error> {
        let c = self.activation.as_ref().ok_or(Error::Permission)?;
        let prepared = c.prepared_observation();
        if !address.revalidate()
            || address.pid() != pid
            || !c.retained_owner_matches(pid, request.root, prepared.nonce, guard)
            || !c.matches(self, guard)
        {
            return Err(Error::Permission);
        }
        let binding_current = c.current_binding(request.binding, self);
        let cross_binding=self.objects.iter().any(|o|matches!(o,Object::Mapping{owner,binding_res,..} if owner.cap==request.mapping && *binding_res!=request.binding.res_id));
        let retired_mapping = c
            .mappings
            .iter()
            .any(|h| h.retired_token(request.binding, request.mapping));
        let rights = (crate::cap::Rights::R
            | crate::cap::Rights::W
            | crate::cap::Rights::M
            | crate::cap::Rights::D)
            .bits();
        let layout_invalid = !pages.is_empty()
            && pages.iter().enumerate().any(|(i, p)| {
                ResId::new(p.res_id).ty() != 0
                    || u64::from(ResId::new(pages[0].res_id).payload()).checked_add(i as u64)
                        != Some(u64::from(ResId::new(p.res_id).payload()))
            });
        let facts = Facts {
            nonce_current: request.nonce == prepared.nonce,
            binding_current,
            cross_binding,
            retired_mapping,
            frame_rights_missing: pages.iter().any(|p| p.rights & rights != rights),
            layout_invalid,
        };
        let scope = Scope {
            pid,
            address_root: address.root(),
            address_revision: address.address_revision(),
            nonce: prepared.nonce,
            backend: prepared.backend_incarnation,
        };
        let before = self.operational_snapshot()?;
        let id = self
            .activation
            .as_mut()
            .unwrap()
            .attempts
            .begin(scope, request, pages, before, facts)?;
        Ok(Attempt {
            id,
            scope,
            request,
            address,
        })
    }
    fn finish_attempt(
        &mut self,
        attempt: &Attempt,
        guard: &IommuCapControlV2,
        result: Result<(), Error>,
        capture: Capture,
    ) -> Result<(), Error> {
        let c = self.activation.as_ref().ok_or(Error::HardwareUnknown)?;
        if !attempt.address.revalidate()
            || !c.retained_owner_matches(
                attempt.scope.pid,
                attempt.request.root,
                attempt.scope.nonce,
                guard,
            )
        {
            return Err(Error::HardwareUnknown);
        }
        let after = self.operational_snapshot()?;
        self.activation.as_mut().unwrap().attempts.finish(
            attempt.id,
            attempt.scope,
            after,
            result,
            capture,
        )
    }
}
#[cfg(all(target_arch = "aarch64", not(test)))]
pub(super) fn start(
    pid: u32,
    request: a::MappingRequest,
    pages: &[Capability],
) -> Result<Attempt, Error> {
    let identity =
        crate::proc::execution_address_identity::proc_execution_address_identity_for_pid(pid)
            .ok_or(Error::Permission)?;
    let address =
        crate::proc::execution_address_identity::pin_proc_execution_address_identity_exact(
            identity,
        )
        .ok_or(Error::Busy)?;
    let scope = a::Request {
        operation: a::OBSERVE_EVIDENCE,
        ..a::Request::abort(request.root, request.nonce)
    };
    let ns = crate::namespace::binding_or_unbound(pid).pid;
    let guard = IommuCapControlV2::capture_activation(pid, ns, &scope).ok_or(Error::Permission)?;
    super::live::RUNTIME
        .lock()
        .as_mut()
        .ok_or(Error::Unavailable)?
        .start_attempt(pid, request, pages, &guard, address)
}
#[cfg(all(target_arch = "aarch64", not(test)))]
pub(super) fn finish(
    attempt: Attempt,
    result: Result<(), Error>,
    capture: Capture,
) -> Result<(), Error> {
    let pid = attempt.scope.pid;
    let request = a::Request {
        operation: a::OBSERVE_EVIDENCE,
        ..a::Request::abort(attempt.request.root, attempt.scope.nonce)
    };
    let ns = crate::namespace::binding_or_unbound(pid).pid;
    let guard =
        IommuCapControlV2::capture_activation(pid, ns, &request).ok_or(Error::HardwareUnknown)?;
    let mut runtime = super::live::RUNTIME.lock();
    let r = runtime.as_mut().ok_or(Error::HardwareUnknown)?;
    let closed = r.finish_attempt(&attempt, &guard, result, capture);
    if closed.is_err() {
        r.invalidated = true;
    }
    closed.and(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn cap(n: u32) -> Capability {
        Capability {
            res_id: 0xf0000000 | n,
            rights: abi::iommu_control::RIGHTS,
            mac: n as u64,
        }
    }
    fn scope() -> Scope {
        Scope {
            pid: 1,
            address_root: 0x1000,
            address_revision: 4,
            nonce: 17,
            backend: 7,
        }
    }
    fn snapshot() -> Snapshot {
        Snapshot {
            digest: Digest256::from_bytes([1; 32]),
            backend: 7,
            next_command: 8,
            next_object: 20,
        }
    }
    fn request() -> a::MappingRequest {
        a::MappingRequest::terminal(a::UNMAP, cap(1), 17, cap(2), cap(3))
    }
    fn facts(kind: u32) -> (Facts, Capture, Error) {
        let mut f = Facts {
            nonce_current: true,
            binding_current: true,
            ..Facts::default()
        };
        let mut c = Capture {
            root_binding_authenticated: true,
            ..Capture::default()
        };
        match kind {
            1 => {
                f.nonce_current = false;
                c.proposal_authenticated = true
            }
            2 => {
                f.cross_binding = true;
                c.proposal_authenticated = true
            }
            3 => f.retired_mapping = true,
            4 => {
                f.frame_rights_missing = true;
                c.exact_frame_tokens = true
            }
            5 => {}
            6 => {
                f.layout_invalid = true;
                c.proposal_authenticated = true
            }
            _ => {}
        }
        (
            f,
            c,
            if kind == 6 {
                Error::Invalid
            } else {
                Error::Permission
            },
        )
    }
    #[test]
    fn six_definite_real_outcome_classes_close_once_and_keep_each_request() {
        let mut ledger = Ledger::new(17, 7).unwrap();
        for kind in 1..=6 {
            let (f, c, e) = facts(kind);
            let mut req = request();
            let mut pages = Vec::new();
            if matches!(kind, 4 | 5 | 6) {
                pages.push(Capability {
                    res_id: 0x1000,
                    rights: 31,
                    mac: 1,
                });
                req = a::MappingRequest::map(cap(1), 17, cap(2), pages.as_ptr() as u64, 1);
            }
            let id = ledger.begin(scope(), req, &pages, snapshot(), f).unwrap();
            assert!(ledger.pending_matches(1, req));
            assert!(ledger.begin(scope(), req, &pages, snapshot(), f).is_err());
            assert!(!ledger.can_abort());
            ledger.finish(id, scope(), snapshot(), Err(e), c).unwrap();
            assert!(ledger.can_abort());
            assert_eq!(ledger.audit.count, kind);
        }
        let audit = ledger.complete_audit().unwrap();
        assert!(audit.complete());
        assert_eq!(audit.mask, 63);
        assert_eq!(a::RejectionAudit::decode(&audit.encode()), Some(audit));
        assert!(
            ledger
                .finish(
                    6,
                    scope(),
                    snapshot(),
                    Err(Error::Permission),
                    Capture::default()
                )
                .is_err()
        );
        assert!(ledger.complete_audit().is_none());
    }
    #[test]
    fn changed_cursor_resource_digest_backend_scope_and_unknown_result_never_close() {
        for mode in 0..7 {
            let mut ledger = Ledger::new(17, 7).unwrap();
            let (f, c, e) = facts(2);
            let id = ledger
                .begin(scope(), request(), &[], snapshot(), f)
                .unwrap();
            let mut after = snapshot();
            let mut who = scope();
            let mut result = Err(e);
            match mode {
                0 => after.next_command += 1,
                1 => after.next_object += 1,
                2 => after.digest = Digest256::from_bytes([2; 32]),
                3 => after.backend += 1,
                4 => who.address_revision += 1,
                5 => result = Err(Error::HardwareUnknown),
                _ => {}
            }
            let outcome = if mode == 6 {
                ledger.finish(0, who, after, result, c)
            } else {
                ledger.finish(id, who, after, result, c)
            };
            assert!(outcome.is_err());
            assert!(!ledger.can_abort());
            assert!(ledger.complete_audit().is_none());
            let raw = ledger.retained_audit();
            assert!(!raw.complete());
            assert_eq!(raw.records[0].kind, 0);
        }
    }
    #[test]
    fn authentic_capture_is_required_for_nonce_binding_and_layout_and_duplicate_is_retained() {
        let mut ledger = Ledger::new(17, 7).unwrap();
        let (f, c, e) = facts(2);
        let id = ledger
            .begin(scope(), request(), &[], snapshot(), f)
            .unwrap();
        ledger.finish(id, scope(), snapshot(), Err(e), c).unwrap();
        let id = ledger
            .begin(scope(), request(), &[], snapshot(), f)
            .unwrap();
        assert!(ledger.finish(id, scope(), snapshot(), Err(e), c).is_ok());
        assert_eq!(ledger.retained_audit().count, 2);
        assert!(ledger.complete_audit().is_none());
        for kind in [1, 2, 6] {
            let mut l = Ledger::new(17, 7).unwrap();
            let (f, _, e) = facts(kind);
            let id = l.begin(scope(), request(), &[], snapshot(), f).unwrap();
            assert!(
                l.finish(id, scope(), snapshot(), Err(e), Capture::default())
                    .is_ok()
            );
            assert!(l.complete_audit().is_none());
        }
        assert!(!IommuCapControlV2::owned_run_tokens_authenticate(
            0,
            abi::namespace::NamespaceId::unbound(),
            cap(1),
            cap(2),
            &[]
        ));
    }
}
