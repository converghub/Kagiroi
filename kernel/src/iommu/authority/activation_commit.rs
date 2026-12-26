//! One-use complete activation. Wire data cannot construct this retained owner.
use super::*;
use crate::iommu::backend::{HardwareIommuBackendV1, IommuEnforcementModeV1};
use abi::iommu_activation as a;

pub(super) struct CommittedOwner<T> {
    candidate: T,
    receipt: a::CommitReceipt,
    pub(super) normal: super::normal_dma::Ledger,
    pub(super) devices: super::normal_device::Ledger<crate::iommu::dma::DmaDeviceLeaseV1>,
    retirement_started: bool,
    retirement_output_attempted: bool,
}
pub(super) type CommittedActivationV2 = CommittedOwner<activation::ActivationCandidateV2>;
impl CommittedActivationV2 {
    pub(super) fn admission_open(&self) -> bool {
        !self.retirement_started
    }
    pub(super) fn backend(&self) -> u64 {
        self.receipt.backend
    }
    pub(super) fn retained_epoch(&self) -> NonZeroU64 {
        NonZeroU64::new(self.receipt.domain_epoch).expect("private committed epoch")
    }
    pub(super) fn epoch_for<H: Hardware>(
        &self,
        cap: Capability,
        r: &Runtime<H>,
    ) -> Option<NonZeroU64> {
        (self.admission_open()
            && self.candidate.retained_members_current(r)
            && self.candidate.current_binding(cap, r))
        .then(|| NonZeroU64::new(self.receipt.domain_epoch))
        .flatten()
    }
}
// The same bounded publication transition is exercised with owned model values
// and with the real pinned candidate. Only this module creates the verified key.
fn publish_verified<T>(
    candidate: &mut Option<T>,
    committed: &mut Option<CommittedOwner<T>>,
    current_key: impl FnOnce(&T) -> (u64, u64),
    receipt: a::CommitReceipt,
    publish: impl FnOnce(&a::CommitReceipt) -> bool,
) -> Result<(), Error> {
    if committed.is_some() || !receipt.valid() {
        return Err(Error::Permission);
    }
    let owner = candidate.as_ref().ok_or(Error::Permission)?;
    if current_key(owner) != (receipt.nonce, receipt.backend) {
        return Err(Error::Permission);
    }
    let normal = super::normal_dma::Ledger::new()?;
    if !publish(&receipt) {
        return Err(Error::Invalid);
    }
    let candidate = candidate.take().expect("verified retained commit owner");
    *committed = Some(CommittedOwner {
        candidate,
        receipt,
        normal,
        devices: super::normal_device::Ledger::new(),
        retirement_started: false,
        retirement_output_attempted: false,
    });
    Ok(())
}

fn publish_retirement<T>(
    committed: &mut Option<CommittedOwner<T>>,
    tombstone: &mut Option<a::RetirementReceipt>,
    receipt: a::RetirementReceipt,
    publish: impl FnOnce(&a::RetirementReceipt) -> bool,
) -> Result<(), Error> {
    let owner = committed.as_ref().ok_or(Error::Permission)?;
    if tombstone.is_some()
        || !owner.retirement_started
        || owner.retirement_output_attempted
        || !receipt.valid()
        || (
            receipt.nonce,
            receipt.backend,
            receipt.domain_epoch,
            receipt.commit_journal_digest,
        ) != (
            owner.receipt.nonce,
            owner.receipt.backend,
            owner.receipt.domain_epoch,
            owner.receipt.final_journal_digest,
        )
        || !owner.normal.can_retire()
        || !owner.devices.can_retire()
    {
        return Err(Error::Permission);
    }
    committed
        .as_mut()
        .expect("retained owner")
        .retirement_output_attempted = true;
    if !publish(&receipt) {
        return Err(Error::HardwareUnknown);
    }
    // Output is known published. This suffix only moves preallocated state and
    // releases the exact old candidate pins; it has no hardware/retry branch.
    *tombstone = Some(receipt);
    drop(committed.take());
    Ok(())
}

impl<H: Hardware> Runtime<H> {
    pub(super) fn activation_retire_committed_v2(
        &mut self,
        pid: u32,
        request: a::Request,
        guard: &IommuCapControlV2,
        address: &impl DelegationAddressPin,
        publish: impl FnOnce(&a::RetirementReceipt) -> bool,
    ) -> Result<(), Error> {
        use sha2::{Digest, Sha256};
        if !request.canonical()
            || request.operation != a::RETIRE_COMMITTED
            || address.identity().0 != pid
            || !address.current()
        {
            return Err(Error::Permission);
        }
        let c = self.committed.as_ref().ok_or(Error::Permission)?;
        if self.retired_activation.is_some() || c.retirement_started {
            return Err(Error::Busy);
        }
        if !c
            .candidate
            .retained_owner_matches(pid, request.root, request.nonce, guard)
            || !c.candidate.matches(self, guard)
        {
            return Err(Error::Permission);
        }
        if !self.delegations.is_empty()
            || self.activation.is_some()
            || self.probe.is_some()
            || self
                .objects
                .iter()
                .any(|o| matches!(o, Object::Mapping { .. }))
            || !c.candidate.retirement_sources_closed()
            || !c.normal.can_retire()
            || !c.devices.can_retire()
        {
            return Err(Error::Busy);
        }
        let normal = c.normal.snapshot(c.receipt, pid, request.root.res_id);
        if !normal.valid() {
            return Err(Error::HardwareUnknown);
        }
        let old = c.receipt;
        let count = c.candidate.binding_count();
        self.committed
            .as_mut()
            .expect("retained owner")
            .retirement_started = true;
        let hardware = self.hardware.activation_retired_fence(count).map_err(|_| {
            self.invalidated = true;
            Error::HardwareUnknown
        })?;
        if !address.current()
            || !self
                .committed
                .as_ref()
                .is_some_and(|c| c.candidate.matches(self, guard))
        {
            self.invalidated = true;
            return Err(Error::HardwareUnknown);
        }
        let receipt = a::RetirementReceipt {
            nonce: old.nonce,
            backend: old.backend,
            domain_epoch: old.domain_epoch,
            owner_pid: pid,
            root_resource: request.root.res_id,
            normal_count: normal.count,
            commit_journal_digest: old.final_journal_digest,
            normal_audit_digest: Sha256::digest(normal.encode()).into(),
            hardware_fence_digest: *hardware.as_bytes(),
        };
        publish_retirement(
            &mut self.committed,
            &mut self.retired_activation,
            receipt,
            publish,
        )
    }
}
#[cfg(all(target_arch = "aarch64", not(test)))]
impl<H: Hardware> Runtime<H> {
    pub(super) fn normal_dma_audit(
        &self,
        pid: u32,
        request: a::Request,
        guard: &IommuCapControlV2,
        publish: impl FnOnce(&a::NormalDmaAudit) -> bool,
    ) -> Result<(), Error> {
        if !request.canonical() || request.operation != a::OBSERVE_NORMAL_DMA {
            return Err(Error::Invalid);
        }
        let committed = self.committed.as_ref().ok_or(Error::Permission)?;
        if !committed
            .candidate
            .retained_owner_matches(pid, request.root, request.nonce, guard)
        {
            return Err(Error::Permission);
        }
        let audit = committed
            .normal
            .snapshot(committed.receipt, pid, request.root.res_id);
        if !audit.valid() {
            return Err(Error::HardwareUnknown);
        }
        if !publish(&audit) {
            return Err(Error::Invalid);
        }
        Ok(())
    }
}
impl<H: Hardware> Runtime<H> {
    pub(super) fn binding_enforcement_mode(
        &self,
        binding: &DmaBindingCustodyV2,
    ) -> IommuEnforcementModeV1 {
        let Some(epoch) = binding.2 else {
            return IommuEnforcementModeV1::Disabled;
        };
        if !binding.0.matches(&self.objects)
            || !binding.1.matches(&self.delegations, &binding.0)
            || self
                .committed
                .as_ref()
                .and_then(|c| c.epoch_for(binding.0.cap, self))
                != Some(epoch)
        {
            return IommuEnforcementModeV1::Disabled;
        }
        IommuEnforcementModeV1::HardwareEnforced {
            backend: HardwareIommuBackendV1::Virtio,
            domain_epoch: epoch,
        }
    }
}

#[cfg(all(target_arch = "aarch64", not(test)))]
impl<H: Hardware> Runtime<H> {
    pub(super) fn activation_commit_v2(
        &mut self,
        pid: u32,
        request: a::Request,
        guard: &IommuCapControlV2,
        address: &crate::proc::execution_address_identity::ProcExecutionAddressIdentityPinV1,
        publish: impl FnOnce(&a::CommitReceipt) -> bool,
    ) -> Result<(), Error> {
        use sha2::{Digest, Sha256};
        if !request.canonical() || request.operation != a::COMMIT {
            return Err(Error::Invalid);
        }
        if self.committed.is_some() || !address.revalidate() || address.pid() != pid {
            return Err(Error::Permission);
        }
        let mut evidence = None;
        self.activation_evidence_v2(
            pid,
            a::Request {
                operation: a::OBSERVE_EVIDENCE,
                ..request
            },
            guard,
            |e| {
                evidence = Some(*e);
                true
            },
        )?;
        let evidence = evidence.ok_or(Error::HardwareUnknown)?;
        let count = self
            .activation
            .as_ref()
            .ok_or(Error::Permission)?
            .binding_count();
        let hardware = match self.hardware.activation_retired_fence(count) {
            Ok(digest) => digest,
            Err(_) => {
                self.invalidated = true;
                return Err(Error::HardwareUnknown);
            }
        };
        if self
            .hardware
            .endpoint_command_context()
            .is_none_or(|(inc, next)| {
                inc.get() != evidence.backend || next.get() != evidence.next_command
            })
            || !self
                .activation
                .as_ref()
                .is_some_and(|c| c.matches(self, guard))
            || !address.revalidate()
        {
            self.invalidated = true;
            return Err(Error::HardwareUnknown);
        }
        let software = self.operational_snapshot()?;
        let evidence_digest = Sha256::digest(evidence.encode()).into();
        let mut journal = Sha256::new();
        journal.update(b"kagiroi.iommu.complete-activation-journal.v2\0");
        journal.update(evidence_digest);
        journal.update(hardware.as_bytes());
        journal.update(software.digest.as_bytes());
        for value in [
            address.root(),
            address.address_revision(),
            evidence.nonce,
            evidence.backend,
            evidence.next_command,
        ] {
            journal.update(value.to_le_bytes());
        }
        let receipt = a::CommitReceipt {
            nonce: request.nonce,
            backend: evidence.backend,
            domain_epoch: request.nonce,
            evidence_digest,
            final_journal_digest: journal.finalize().into(),
        };
        if !receipt.valid() {
            return Err(Error::HardwareUnknown);
        }
        // Prepared user-copy custody and the caller pin span this call. No
        // authority is made visible until copying succeeded; the suffix moves
        // already owned state only, without allocation, hardware or fallibility.
        publish_verified(
            &mut self.activation,
            &mut self.committed,
            |c| {
                let r = c.prepared_observation();
                (r.nonce, r.backend_incarnation)
            },
            receipt,
            publish,
        )
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn retirement_output_is_one_attempt_and_only_known_publication_drops_the_epoch() {
        struct Counted(alloc::sync::Arc<core::sync::atomic::AtomicUsize>);
        impl Drop for Counted {
            fn drop(&mut self) {
                self.0.fetch_add(1, Ordering::SeqCst);
            }
        }
        for mode in 0..5 {
            let drops = alloc::sync::Arc::new(core::sync::atomic::AtomicUsize::new(0));
            let mut pending = Some(Counted(drops.clone()));
            let mut committed = None;
            let commit = a::CommitReceipt {
                nonce: 17,
                backend: 7,
                domain_epoch: 17,
                evidence_digest: [1; 32],
                final_journal_digest: [2; 32],
            };
            publish_verified(&mut pending, &mut committed, |_| (17, 7), commit, |_| true).unwrap();
            let good = a::RetirementReceipt {
                nonce: 17,
                backend: 7,
                domain_epoch: 17,
                owner_pid: 1,
                root_resource: 0xf000_0001,
                normal_count: 0,
                commit_journal_digest: [2; 32],
                normal_audit_digest: [3; 32],
                hardware_fence_digest: [4; 32],
            };
            let mut receipt = good;
            let mut tombstone = None;
            if mode != 1 {
                committed.as_mut().unwrap().retirement_started = true;
            }
            if mode == 2 {
                receipt.nonce = 18;
                receipt.domain_epoch = 18;
            }
            if mode == 3 {
                receipt.commit_journal_digest = [5; 32];
            }
            let result = publish_retirement(&mut committed, &mut tombstone, receipt, |_| mode != 4);
            if mode == 0 {
                result.unwrap();
                assert!(committed.is_none());
                assert_eq!(tombstone, Some(good));
                assert_eq!(drops.load(Ordering::SeqCst), 1);
                assert_eq!(
                    publish_retirement(&mut committed, &mut tombstone, receipt, |_| panic!(
                        "retired replay"
                    )),
                    Err(Error::Permission)
                );
            } else {
                assert!(result.is_err());
                assert!(committed.is_some() && tombstone.is_none());
                assert_eq!(drops.load(Ordering::SeqCst), 0);
                if mode == 4 {
                    assert_eq!(
                        publish_retirement(&mut committed, &mut tombstone, receipt, |_| panic!(
                            "unknown output replay"
                        )),
                        Err(Error::Permission)
                    );
                }
            }
        }
    }
    use super::*;
    #[test]
    fn publication_failure_replay_and_stale_scope_preserve_one_linear_owner() {
        struct Owner {
            key: (u64, u64),
            drops: alloc::sync::Arc<core::sync::atomic::AtomicUsize>,
        }
        impl Drop for Owner {
            fn drop(&mut self) {
                self.drops.fetch_add(1, Ordering::SeqCst);
            }
        }
        let drops = alloc::sync::Arc::new(core::sync::atomic::AtomicUsize::new(0));
        let mut pending = Some(Owner {
            key: (17, 7),
            drops: drops.clone(),
        });
        let mut committed = None;
        let good = a::CommitReceipt {
            nonce: 17,
            backend: 7,
            domain_epoch: 17,
            evidence_digest: [1; 32],
            final_journal_digest: [2; 32],
        };
        for bad in [
            a::CommitReceipt {
                nonce: 18,
                domain_epoch: 18,
                ..good
            },
            a::CommitReceipt { backend: 8, ..good },
            a::CommitReceipt {
                domain_epoch: 18,
                ..good
            },
        ] {
            assert_eq!(
                publish_verified(
                    &mut pending,
                    &mut committed,
                    |c| c.key,
                    bad,
                    |_| panic!("foreign publication")
                ),
                Err(Error::Permission)
            );
            assert!(pending.is_some() && committed.is_none());
            assert_eq!(drops.load(Ordering::SeqCst), 0);
        }
        assert_eq!(
            publish_verified(&mut pending, &mut committed, |c| c.key, good, |_| false),
            Err(Error::Invalid)
        );
        assert!(pending.is_some() && committed.is_none());
        assert_eq!(drops.load(Ordering::SeqCst), 0);
        publish_verified(
            &mut pending,
            &mut committed,
            |c| c.key,
            good,
            |r| {
                assert_eq!(*r, good);
                true
            },
        )
        .unwrap();
        assert!(pending.is_none());
        assert_eq!(committed.as_ref().unwrap().candidate.key, (17, 7));
        assert_eq!(drops.load(Ordering::SeqCst), 0);
        assert_eq!(
            publish_verified(
                &mut pending,
                &mut committed,
                |c| c.key,
                good,
                |_| panic!("replay")
            ),
            Err(Error::Permission)
        );
        drop(committed);
        assert_eq!(drops.load(Ordering::SeqCst), 1);
    }
}

#[cfg(test)]
pub(super) fn exercise_pinned_epoch_fixture<H: Hardware>(
    r: &mut Runtime<H>,
    pid: u32,
    ns: abi::namespace::NamespaceId,
    root: Capability,
    binding: Capability,
) {
    use crate::cap::table::{ExactCapabilityMutationAuthorityV1, ExactCapabilityMutationRequestV1};
    let capture = |r: &Runtime<H>| {
        let req = ExactCapabilityMutationRequestV1::scoped(
            pid,
            binding,
            abi::iommu_control::RIGHTS,
            ns,
            abi::capability::CapabilityDomain::PID,
        );
        let guard = ExactCapabilityMutationAuthorityV1::capture(&[req]).unwrap();
        r.capture_dma_binding(pid, binding, &guard, None).unwrap()
    };
    let prior = capture(r);
    assert_eq!(
        r.binding_enforcement_mode(&prior),
        IommuEnforcementModeV1::Disabled
    );
    let prepared = r.activation.as_ref().unwrap().prepared_observation();
    assert_eq!(r.activation.as_ref().unwrap().binding_count(), 2);
    // Modeled hardware evidence only; this fixture isolates the real pinned
    // owner publication and normal-admission scope. Native verifies its own data.
    let receipt = a::CommitReceipt {
        nonce: prepared.nonce,
        backend: prepared.backend_incarnation,
        domain_epoch: prepared.nonce,
        evidence_digest: [1; 32],
        final_journal_digest: [2; 32],
    };
    publish_verified(
        &mut r.activation,
        &mut r.committed,
        |c| {
            let d = c.prepared_observation();
            (d.nonce, d.backend_incarnation)
        },
        receipt,
        |_| true,
    )
    .unwrap();
    assert_eq!(
        r.binding_enforcement_mode(&prior),
        IommuEnforcementModeV1::Disabled,
        "pre-commit borrow must not acquire a later epoch"
    );
    let mut current = capture(r);
    assert_eq!(
        r.binding_enforcement_mode(&current)
            .require_hardware_enforced(),
        NonZeroU64::new(prepared.nonce).ok_or(abi::iommu::IommuError::HardwareEnforcementRequired)
    );
    current.2 = NonZeroU64::new(prepared.nonce + 1);
    assert_eq!(
        r.binding_enforcement_mode(&current),
        IommuEnforcementModeV1::Disabled
    );
    current.2 = NonZeroU64::new(prepared.nonce);
    let mapping = IommuMappingIdentityV2::new(
        current.domain(),
        NonZeroU64::MIN,
        0x1000,
        1,
        1,
        abi::iommu::IommuPerm::R | abi::iommu::IommuPerm::DMA,
    );
    let command = current.prepare_unmap_command(mapping).unwrap();
    assert_eq!(command.binding.2, current.2);
    let abort = a::Request::abort(root, prepared.nonce);
    let guard = IommuCapControlV2::capture_activation(pid, ns, &abort).unwrap();
    assert!(
        r.activation_prepare_v2(pid, abort, guard, |_| panic!("committed abort"))
            .is_err()
    );
    assert!(r.committed.is_some());
    r.invalidated = true;
    assert_eq!(
        r.binding_enforcement_mode(&current),
        IommuEnforcementModeV1::Disabled
    );
    assert!(current.prepare_unmap_command(mapping).is_ok());
    assert!(r.committed.is_some());
    r.invalidated = false;
    // The first retirement effect seals fresh MAP/BME admission even while its
    // original candidate pins remain retained after interrupted output.
    r.committed.as_mut().unwrap().retirement_started = true;
    assert_eq!(
        r.binding_enforcement_mode(&current),
        IommuEnforcementModeV1::Disabled
    );
    let after_retirement_started = capture(r);
    assert_eq!(
        r.binding_enforcement_mode(&after_retirement_started),
        IommuEnforcementModeV1::Disabled
    );
    assert!(
        current.prepare_unmap_command(mapping).is_ok(),
        "retained safety terminal remains available"
    );
    drop(after_retirement_started);
    // Restore this modeled fixture to continue the existing real CAP/RES corpus.
    drop(command);
    drop(current);
    drop(prior);
    r.activation = Some(r.committed.take().unwrap().candidate);
}
