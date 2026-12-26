//! Exact single-region endpoint enable ownership. Device protocol stays in libOS.
use super::*;
use crate::iommu::dma::DmaDeviceLeaseV1;
use abi::endpoint_dma as a;
struct Owner<T> {
    cap: Capability,
    view: a::Observation,
    domain: IommuDomainIdentityV2,
    lease: Option<T>,
    disable_attempted: bool,
}
impl<T> Drop for Owner<T> {
    fn drop(&mut self) {
        if let Some(lease) = self.lease.take() {
            core::mem::forget(lease);
        }
    }
}
/// Revision pins protect each syscall; the registry incarnation identifies the
/// address space across unrelated page-table edits between ENABLE and DISABLE.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct StableAddress {
    pid: u32,
    root: u64,
    incarnation: u64,
}
fn same_mapping_scope(a: &a::Observation, b: &a::Observation) -> bool {
    let strip = |v: &a::Observation| a::Observation {
        irq_resource: 0,
        irq_incarnation: 0,
        irq_ring_generation: 0,
        ..*v
    };
    strip(a).same_scope(&strip(b))
}
fn stable_address(
    address: &impl DelegationAddressPin,
    mapping_identity: (u64, u64),
) -> Result<StableAddress, Error> {
    let (pid, root, revision) = address.identity();
    if !address.current()
        || pid == 0
        || root == 0
        || revision == 0
        || mapping_identity.0 != root
        || mapping_identity.1 == 0
    {
        return Err(Error::Permission);
    }
    Ok(StableAddress {
        pid,
        root,
        incarnation: mapping_identity.1,
    })
}
pub(super) struct Ledger<T> {
    slots: heapless::Vec<Owner<T>, { abi::iommu_activation::MAX_BINDINGS }>,
    // Only active/indeterminate client loans occupy this bounded journal.
    shared_reads: alloc::vec::Vec<IommuMappingIdentityV2>,
}
impl<T> Ledger<T> {
    pub(super) fn can_retire(&self) -> bool {
        self.shared_reads.is_empty()
            && self
                .slots
                .iter()
                .all(|o| o.lease.is_none() && o.disable_attempted && o.view.phase == a::DISABLED)
    }
    pub(super) const fn new() -> Self {
        Self {
            slots: heapless::Vec::new(),
            shared_reads: alloc::vec::Vec::new(),
        }
    }
    fn has_domain(&self, domain: IommuDomainIdentityV2) -> bool {
        self.slots.iter().any(|o| o.domain == domain)
    }
    pub(super) fn blocks_domain(&self, domain: IommuDomainIdentityV2) -> bool {
        self.slots
            .iter()
            .any(|o| o.domain == domain && (o.lease.is_some() || o.view.phase == a::ENABLED))
    }
    fn enable_with(
        &mut self,
        cap: Capability,
        mut view: a::Observation,
        domain: IommuDomainIdentityV2,
        lease: T,
        effect: impl FnOnce(&T) -> Result<(), Error>,
        publish: impl FnOnce(&a::Observation) -> bool,
    ) -> Result<(), Error> {
        if !view.valid()
            || view.phase != a::ENABLED
            || self.slots.is_full()
            || self
                .slots
                .iter()
                .any(|o| o.domain == domain || o.view.endpoint_resource == view.endpoint_resource)
        {
            return Err(Error::Busy);
        }
        view.phase = a::INDETERMINATE;
        let index = self.slots.len();
        if self
            .slots
            .push(Owner {
                cap,
                view,
                domain,
                lease: Some(lease),
                disable_attempted: false,
            })
            .is_err()
        {
            return Err(Error::Capacity);
        }
        let owner = &mut self.slots[index];
        effect(owner.lease.as_ref().expect("retained before hardware"))?;
        let complete = a::Observation {
            phase: a::ENABLED,
            ..owner.view
        };
        if !publish(&complete) {
            return Err(Error::HardwareUnknown);
        }
        owner.view = complete;
        Ok(())
    }
    fn observe(&self, cap: Capability, view: &a::Observation) -> Result<a::Observation, Error> {
        self.slots
            .iter()
            .find(|o| o.cap == cap && same_mapping_scope(&o.view, view))
            .map(|o| o.view)
            .ok_or(Error::Permission)
    }
    fn disable_with(
        &mut self,
        cap: Capability,
        view: &a::Observation,
        effect: impl FnOnce(&T) -> Result<(), Error>,
        publish: impl FnOnce(&a::Observation) -> bool,
    ) -> Result<(), Error> {
        let owner = self
            .slots
            .iter_mut()
            .find(|o| o.cap == cap && same_mapping_scope(&o.view, view))
            .ok_or(Error::Permission)?;
        if owner.disable_attempted || owner.lease.is_none() {
            return Err(Error::Busy);
        }
        owner.disable_attempted = true;
        owner.view.phase = a::INDETERMINATE;
        effect(
            owner
                .lease
                .as_ref()
                .expect("retained until known off and output"),
        )?;
        let complete = a::Observation {
            phase: a::DISABLED,
            ..owner.view
        };
        if !publish(&complete) {
            return Err(Error::HardwareUnknown);
        }
        owner.view = complete;
        drop(owner.lease.take());
        Ok(())
    }
}

/// The DMA table's real retained mapping and current Runtime check issue this
/// borrow. Neither an endpoint selector nor an Observation can construct it.
#[cfg(all(target_arch = "aarch64", not(test)))]
pub(crate) struct StartBorrow<'a> {
    lease: &'a DmaDeviceLeaseV1,
    key: (u32, u32, u64),
    address_root: u64,
}
#[cfg(all(target_arch = "aarch64", not(test)))]
impl StartBorrow<'_> {
    pub(crate) fn target(&self) -> Option<(u32, u64)> {
        self.cpu_owner_parts()
            .map(|_| {
                (
                    self.lease.binding().1.publication.owner_pid(),
                    self.address_root,
                )
            })
            .filter(|(_, r)| *r != 0)
    }
    pub(crate) fn irq(&self) -> Option<&crate::arch::aarch64::irq::DmaIrqDependencyV2> {
        self.lease.irq()
    }
    pub(crate) fn cpu_owner_parts(&self) -> Option<(u32, u32, u64)> {
        self.lease
            .current_for(
                self.lease.binding().1.publication.owner_pid(),
                self.lease.capability(),
            )
            .then_some(self.key)
    }
}
#[cfg(all(target_arch = "aarch64", not(test)))]
pub(crate) struct StopBorrow<'a> {
    lease: &'a DmaDeviceLeaseV1,
    key: (u32, u32, u64),
    address_root: u64,
}
#[cfg(all(target_arch = "aarch64", not(test)))]
impl StopBorrow<'_> {
    pub(crate) fn retains_irq_dependency(&self) -> bool {
        self.cpu_owner_parts().is_some()
            && self.lease.irq().is_some_and(|irq| {
                irq.retained_for(
                    self.lease.binding().1.publication.owner_pid(),
                    self.address_root,
                )
            })
    }
    pub(crate) fn cpu_owner_parts(&self) -> Option<(u32, u32, u64)> {
        self.lease
            .current_for(
                self.lease.binding().1.publication.owner_pid(),
                self.lease.capability(),
            )
            .then_some(self.key)
    }
}

impl Ledger<DmaDeviceLeaseV1> {
    /// A live endpoint may gain disjoint read-only data while the control
    /// region stays pinned. Only the authenticated holder of this enabled
    /// endpoint can request this. An unknown MAP/UNMAP retains its journal.
    pub(super) fn prepare_shared_read(
        &mut self,
        b: &DmaBindingCustodyV2,
        op: IommuCommandOperationV2,
        m: IommuMappingIdentityV2,
    ) -> bool {
        if !m.is_shared_read() || m.perm() != abi::iommu::IommuPerm::R {
            return false;
        }
        if op == IommuCommandOperationV2::Unmap {
            return self.shared_reads.contains(&m);
        }
        if !self.slots.iter().any(|o| {
            o.domain == m.domain()
                && !o.disable_attempted
                && o.view.phase == a::ENABLED
                && o.lease
                    .as_ref()
                    .is_some_and(|l| l.binding() == b && l.mapping() != m)
        }) {
            return false;
        }
        if self.shared_reads.len() >= 256
            || self.shared_reads.contains(&m)
            || self.shared_reads.try_reserve(1).is_err()
        {
            return false;
        }
        self.shared_reads.push(m);
        true
    }
    pub(super) fn finish_shared_read(
        &mut self,
        op: IommuCommandOperationV2,
        m: IommuMappingIdentityV2,
        result: IommuCommandResultV2,
    ) {
        if (op == IommuCommandOperationV2::Unmap
            && result.effect == IommuCommandEffectV2::Committed
            && result.activation_health == IommuActivationHealthV2::Healthy)
            || (op == IommuCommandOperationV2::Map
                && matches!(
                    result.effect,
                    IommuCommandEffectV2::RejectedNoRequestedEffect(_)
                ))
        {
            if let Some(i) = self.shared_reads.iter().position(|v| *v == m) {
                self.shared_reads.swap_remove(i);
            }
        }
    }
}

impl<H: Hardware> Runtime<H> {
    fn normal_device_view(
        &self,
        pid: u32,
        lease: &DmaDeviceLeaseV1,
        address: &impl DelegationAddressPin,
        mapping_identity: (u64, u64),
    ) -> Result<a::Observation, Error> {
        let b = lease.binding();
        let stable = stable_address(address, mapping_identity)?;
        let (address_pid, root, revision) = address.identity();
        if !lease.current_for(pid, lease.capability())
            || !address.current()
            || address_pid != pid
            || root == 0
            || revision == 0
            || b.1.publication.owner_pid() != pid
            || !b.0.matches(&self.objects)
            || !b.1.matches(&self.delegations, &b.0)
            || b.1
                .delegated
                .as_ref()
                .is_some_and(|d| d.address_root != root)
        {
            return Err(Error::Permission);
        }
        let c = self.committed.as_ref().ok_or(Error::Unavailable)?;
        let epoch = c.retained_epoch();
        if b.2 != Some(epoch) {
            return Err(Error::Permission);
        }
        let backend = c.backend();
        let v = a::Observation {
            phase: a::DISABLED,
            owner_pid: pid,
            dma_resource: lease.capability().res_id,
            mapping_generation: lease.mapping().mapping_generation().get(),
            binding_resource: b.0.cap.res_id,
            endpoint_resource: b.0.endpoint_res,
            binding_incarnation: b.0.authority.incarnation,
            endpoint_incarnation: b.0.endpoint_generation.get(),
            domain_epoch: epoch.get(),
            backend,
            address_root: root,
            address_incarnation: stable.incarnation,
            endpoint: b.0.endpoint,
            namespace: b.1.namespace.raw(),
            irq_resource: 0,
            irq_incarnation: 0,
            irq_ring_generation: 0,
        };
        v.valid().then_some(v).ok_or(Error::Permission)
    }
    #[cfg(all(target_arch = "aarch64", not(test)))]
    fn normal_device_control(
        &mut self,
        pid: u32,
        request: a::Request,
        mut lease: DmaDeviceLeaseV1,
        caps: &crate::cap::table::ExactCapabilityMutationAuthorityV1,
        address: &impl DelegationAddressPin,
        mapping_identity: (u64, u64),
        publish: impl FnOnce(&a::Observation) -> bool,
    ) -> Result<(), Error> {
        if !request.canonical() || !lease.current_for(pid, request.dma) {
            return Err(Error::Permission);
        }
        let mut view = self.normal_device_view(pid, &lease, address, mapping_identity)?;
        let key = (
            view.endpoint,
            view.endpoint_resource,
            view.endpoint_incarnation,
        );
        match request.operation {
            a::ENABLE => {
                self.binding_enforcement_mode(lease.binding())
                    .require_hardware_enforced()
                    .map_err(|_| Error::Unavailable)?;
                // Same lock as normal MAP admission: another region cannot enter
                // between this hardware/journal fence and retained gate publication.
                match self.hardware.normal_single_mapping_fence(lease.mapping()) {
                    Ok(()) => {}
                    Err(abi::iommu::IommuError::DomainAuthorityMismatch) => {
                        return Err(Error::Busy);
                    }
                    Err(_) => {
                        self.invalidated = true;
                        return Err(Error::HardwareUnknown);
                    }
                }
                let domain = lease.mapping().domain();
                let irq = crate::arch::aarch64::pci::prepare_normal_dma_irq_v2(
                    &StartBorrow {
                        lease: &lease,
                        key,
                        address_root: view.address_root,
                    },
                    request.irq,
                    caps,
                )
                .map_err(|_| Error::Permission)?;
                let (resource, incarnation, generation) = irq.identity();
                view.phase = a::ENABLED;
                view.irq_resource = resource;
                view.irq_incarnation = incarnation;
                view.irq_ring_generation = generation;
                if !view.valid() {
                    return Err(Error::Permission);
                }
                lease.attach_irq(irq)?;
                self.committed
                    .as_mut()
                    .ok_or(Error::Unavailable)?
                    .devices
                    .enable_with(
                        request.dma,
                        view,
                        domain,
                        lease,
                        |lease| {
                            crate::arch::aarch64::pci::arm_normal_dma_device_v1(&StartBorrow {
                                lease,
                                key,
                                address_root: view.address_root,
                            })
                            .map_err(|_| Error::HardwareUnknown)
                        },
                        publish,
                    )
            }
            a::DISABLE => self
                .committed
                .as_mut()
                .ok_or(Error::Unavailable)?
                .devices
                .disable_with(
                    request.dma,
                    &view,
                    |held| {
                        crate::arch::aarch64::pci::stop_normal_dma_device_v1(&StopBorrow {
                            lease: held,
                            key,
                            address_root: view.address_root,
                        })
                        .map_err(|_| Error::HardwareUnknown)
                    },
                    publish,
                ),
            a::OBSERVE => {
                let ledger = &self.committed.as_ref().ok_or(Error::Unavailable)?.devices;
                let data = if ledger.has_domain(lease.mapping().domain()) {
                    ledger.observe(request.dma, &view)?
                } else {
                    // A never-enabled region has no retained gate receipt. Only
                    // actual protected-assignment/BME-off/status-reset readback
                    // may report it off; absence of an owner is insufficient.
                    crate::arch::aarch64::pci::observe_normal_dma_device_off_v1(&StopBorrow {
                        lease: &lease,
                        key,
                        address_root: view.address_root,
                    })
                    .map_err(|_| Error::HardwareUnknown)?;
                    a::Observation {
                        phase: a::DISABLED,
                        ..view
                    }
                };
                publish(&data).then_some(()).ok_or(Error::Invalid)
            }
            _ => Err(Error::Invalid),
        }
    }
}

#[cfg(all(target_arch = "aarch64", not(test)))]
pub(crate) fn control(
    pid: u32,
    request: a::Request,
    publish: impl FnOnce(&a::Observation) -> bool,
) -> Result<(), Error> {
    use crate::cap::table::{
        ExactCapabilityMutationAuthorityV1 as Capture, ExactCapabilityMutationRequestV1 as Operand,
    };
    if !request.canonical() {
        return Err(Error::Invalid);
    }
    let dma_operand = Operand::resident(pid, request.dma, crate::cap::Rights::M.bits());
    let caps = if request.operation == a::ENABLE {
        Capture::capture_dma_inputs(
            pid,
            &[
                dma_operand,
                Operand::resident(pid, request.irq, crate::cap::Rights::X.bits()),
            ],
        )
    } else {
        Capture::capture_dma_inputs(pid, &[dma_operand])
    }
    .ok_or(Error::Permission)?;
    let identity =
        crate::proc::execution_address_identity::proc_execution_address_identity_for_pid(pid)
            .ok_or(Error::Permission)?;
    let address =
        crate::proc::execution_address_identity::pin_proc_execution_address_identity_exact(
            identity,
        )
        .ok_or(Error::Permission)?;
    let result = (|| {
        if crate::proc::current_pid() != Some(pid)
            || !caps.inputs_owned_by(pid)
            || !caps.revalidate_all()
            || !address.revalidate()
        {
            return Err(Error::Permission);
        }
        let lease = crate::iommu::dma::capture_device_lease_v1(pid, request.dma, &caps)?;
        let mapping_identity =
            crate::memory::mapping_lease::execution_address_identity_for_pid(pid)
                .ok_or(Error::Permission)?;
        super::live::RUNTIME
            .lock()
            .as_mut()
            .ok_or(Error::Unavailable)?
            .normal_device_control(
                pid,
                request,
                lease,
                &caps,
                &address,
                mapping_identity,
                publish,
            )
    })();
    // CAP guard precedes release of the Proc address pin on every suffix.
    drop(caps);
    drop(address);
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cap::res_table::ResTable;
    #[test]
    fn unresolved_shared_read_pins_the_domain_until_its_exact_unmap() {
        use super::super::super::backend::IommuActivationInvalidationV2;
        use abi::iommu::{IommuError, IommuPerm};
        let mut ledger = Ledger::<DmaDeviceLeaseV1>::new();
        let mapping = |generation| {
            IommuMappingIdentityV2::new(
                IommuDomainIdentityV2::for_test(7, 3),
                NonZeroU64::new(generation).unwrap(),
                0x100000,
                0x100,
                1,
                IommuPerm::R,
            )
        };
        let loan = mapping(55);
        let other = mapping(56);
        ledger.shared_reads.push(loan);
        let unmap = IommuCommandOperationV2::Unmap;
        let req = IommuCommandRequestV2::new(NonZeroU64::MIN, NonZeroU64::MIN, unmap, loan);
        let unknown = IommuCommandResultV2::unknown(
            req.identity,
            IommuError::BackendUnavailable,
            IommuActivationInvalidationV2::CommandOutcomeUnknown,
        );
        ledger.finish_shared_read(unmap, loan, unknown);
        assert!(!ledger.can_retire());
        let rejected = IommuCommandResultV2::rejected(req.identity, IommuError::NoBinding);
        ledger.finish_shared_read(unmap, loan, rejected);
        assert!(!ledger.can_retire());
        ledger.finish_shared_read(unmap, other, IommuCommandResultV2::committed(req.identity));
        assert!(!ledger.can_retire());
        ledger.finish_shared_read(unmap, loan, IommuCommandResultV2::committed(req.identity));
        assert!(ledger.can_retire());
    }
    fn view(generation: u64) -> a::Observation {
        a::Observation {
            phase: a::ENABLED,
            owner_pid: 1,
            dma_resource: 0x40000001,
            mapping_generation: generation,
            binding_resource: 0xf0000002,
            endpoint_resource: 0xf0000003,
            binding_incarnation: 8,
            endpoint_incarnation: 9,
            domain_epoch: 1,
            backend: 1,
            address_root: 0x1000,
            address_incarnation: 2,
            endpoint: 24,
            namespace: 0,
            irq_resource: 0x10000023,
            irq_incarnation: 11,
            irq_ring_generation: 2,
        }
    }
    #[test]
    fn enabled_dma_keeps_irq_resource_after_line_pin_retirement_until_known_device_off_output() {
        for published in [false, true] {
            let table = ResTable::<16>::new();
            let dma = ResId::new(0x40000001);
            let irq = ResId::new(0x10000023);
            table.claim(dma, 1).unwrap();
            table.claim(irq, 1).unwrap();
            let da = table.authority_snapshot_of(dma).unwrap();
            let ia = table.authority_snapshot_of(irq).unwrap();
            let line_pin = table.pin_dependency_authority(irq, ia).unwrap();
            let dma_pin = table.pin_dependency_authority(dma, da).unwrap();
            let irq_dependency = table.pin_dependency_authority(irq, ia).unwrap();
            let mut ledger = Ledger::new();
            let cap = Capability {
                res_id: dma.0,
                rights: 31,
                mac: 7,
            };
            let mut v = view(da.incarnation);
            v.irq_incarnation = ia.incarnation;
            ledger
                .enable_with(
                    cap,
                    v,
                    IommuDomainIdentityV2::for_test(1, 1),
                    (dma_pin, irq_dependency),
                    |_| Ok(()),
                    |_| true,
                )
                .unwrap();
            // Model a completed line RETIRE only; actual RES guards must still
            // reject transferring that line while the device-on lease exists.
            drop(line_pin);
            assert!(table.reserve_authority_transfer(irq, ia, 2).is_err());
            assert!(table.release(dma, 1).is_err());
            let neutral = a::Observation {
                phase: a::DISABLED,
                irq_resource: 0,
                irq_incarnation: 0,
                irq_ring_generation: 0,
                ..v
            };
            assert!(neutral.valid());
            let result = ledger.disable_with(
                cap,
                &neutral,
                |_| Ok(()),
                |off| {
                    assert!(off.same_scope(&v));
                    assert_eq!(off.irq_resource, irq.0);
                    published
                },
            );
            assert_eq!(result.is_ok(), published);
            assert_eq!(
                table.reserve_authority_transfer(irq, ia, 2).is_ok(),
                published
            );
            assert_eq!(table.release(dma, 1).is_ok(), published);
        }
    }
    #[test]
    fn exact_dma_pin_survives_unknown_enable_disable_and_output_until_known_off() {
        for mode in 0..5 {
            let table = ResTable::<16>::new();
            let res = ResId::new(0x40000001);
            table.claim(res, 1).unwrap();
            let authority = table.authority_snapshot_of(res).unwrap();
            let pin = table.pin_dependency_authority(res, authority).unwrap();
            let mut l = Ledger::new();
            let domain = IommuDomainIdentityV2::for_test(1, 1);
            let cap = Capability {
                res_id: res.0,
                rights: 31,
                mac: 7,
            };
            let v = view(authority.incarnation);
            let result = l.enable_with(
                cap,
                v,
                domain,
                pin,
                |_| {
                    if mode == 1 {
                        Err(Error::HardwareUnknown)
                    } else {
                        Ok(())
                    }
                },
                |_| mode != 2,
            );
            assert_eq!(result.is_ok(), !matches!(mode, 1 | 2));
            assert!(l.blocks_domain(domain));
            assert!(table.reserve_authority(res, authority).is_err());
            let result = l.disable_with(
                cap,
                &v,
                |_| {
                    if mode == 3 {
                        Err(Error::HardwareUnknown)
                    } else {
                        Ok(())
                    }
                },
                |_| mode != 4,
            );
            assert_eq!(result.is_ok(), mode < 3);
            assert_eq!(l.blocks_domain(domain), mode >= 3);
            assert_eq!(table.reserve_authority(res, authority).is_ok(), mode < 3);
            assert!(
                l.disable_with(cap, &v, |_| panic!("disable replay"), |_| true)
                    .is_err()
            );
        }
    }
    #[test]
    fn dropping_unknown_owner_never_releases_dma_res_pin() {
        let table = ResTable::<16>::new();
        let res = ResId::new(0x40000001);
        table.claim(res, 1).unwrap();
        let authority = table.authority_snapshot_of(res).unwrap();
        let pin = table.pin_dependency_authority(res, authority).unwrap();
        let mut l = Ledger::new();
        let d = IommuDomainIdentityV2::for_test(1, 1);
        let cap = Capability {
            res_id: res.0,
            rights: 31,
            mac: 7,
        };
        assert!(
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| l.enable_with(
                cap,
                view(authority.incarnation),
                d,
                pin,
                |_| panic!("interrupted"),
                |_| true
            )))
            .is_err()
        );
        drop(l);
        assert!(table.reserve_authority(res, authority).is_err());
    }
    #[test]
    fn stable_space_survives_revision_change_and_foreign_space_cannot_close() {
        let mirror =
            crate::execution_address_identity_core::ExecutionAddressIdentityMirrorV1::<1>::new();
        assert!(mirror.publish(0, 1, 0x1000, 2));
        let first = mirror.pin_exact(0, 1, 0x1000, 2).unwrap();
        let initial = stable_address(&first, (0x1000, 77)).unwrap();
        assert!(!mirror.clear(0, 1));
        drop(first);
        assert!(mirror.clear(0, 1));
        assert!(mirror.publish(0, 1, 0x1000, 3));
        let next = mirror.pin_exact(0, 1, 0x1000, 3).unwrap();
        assert_eq!(stable_address(&next, (0x1000, 77)).unwrap(), initial);
        assert_ne!(stable_address(&next, (0x1000, 78)).unwrap(), initial);
        assert!(stable_address(&next, (0x2000, 77)).is_err());
        let mut l = Ledger::new();
        let cap = Capability {
            res_id: 0x40000001,
            rights: 31,
            mac: 7,
        };
        let v = a::Observation {
            address_incarnation: initial.incarnation,
            ..view(7)
        };
        let d = IommuDomainIdentityV2::for_test(1, 1);
        l.enable_with(cap, v, d, (), |_| Ok(()), |_| true).unwrap();
        assert!(
            l.disable_with(
                cap,
                &a::Observation {
                    address_incarnation: 78,
                    ..v
                },
                |_| panic!("foreign space"),
                |_| true
            )
            .is_err()
        );
        let same = stable_address(&next, (0x1000, 77)).unwrap();
        assert!(
            l.disable_with(
                cap,
                &a::Observation {
                    address_incarnation: same.incarnation,
                    ..v
                },
                |_| Ok(()),
                |_| true
            )
            .is_ok()
        );
    }
    #[test]
    fn interrupted_effect_retains_owner_and_duplicate_domain_rejects_before_callback() {
        let mut l = Ledger::new();
        let domain = IommuDomainIdentityV2::for_test(1, 1);
        let cap = Capability {
            res_id: 0x40000001,
            rights: 31,
            mac: 7,
        };
        let v = view(7);
        assert!(
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| l.enable_with(
                cap,
                v,
                domain,
                (),
                |_| panic!("interrupted"),
                |_| true
            )))
            .is_err()
        );
        assert!(l.blocks_domain(domain));
        assert_eq!(l.observe(cap, &v).unwrap().phase, a::INDETERMINATE);
        assert!(
            l.enable_with(cap, v, domain, (), |_| panic!("replay"), |_| true)
                .is_err()
        );
        assert!(
            l.disable_with(
                Capability { mac: 8, ..cap },
                &v,
                |_| panic!("foreign"),
                |_| true
            )
            .is_err()
        );
        assert!(
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| l.disable_with(
                cap,
                &v,
                |_| panic!("interrupted stop"),
                |_| true
            )))
            .is_err()
        );
        assert!(l.blocks_domain(domain));
        assert!(
            l.disable_with(cap, &v, |_| panic!("stop replay"), |_| true)
                .is_err()
        );
    }
}
