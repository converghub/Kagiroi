//! Retained preparation custody; the separate commit module consumes complete evidence.
use super::*;
use abi::iommu_activation as activation;
use sha2::{Digest, Sha256};

pub(super) struct ActivationCandidateV2 {
    pid: u32,
    root: Capability,
    root_authority: ResAuthoritySnapshotV1,
    root_pin: Pin,
    bindings: Vec<MappingBindingDependencyV2>,
    reply: activation::Reply,
    pub(super) mappings: Vec<super::activation_mappings::History>,
    pub(super) devices: Vec<super::activation_device::Slot>,
    pub(super) attempts: super::activation_attempts::Ledger,
}

impl ActivationCandidateV2 {
    pub(super) fn binding_count(&self) -> usize {
        self.bindings.len()
    }
    pub(super) fn retirement_sources_closed(&self) -> bool {
        self.attempts.can_abort()
            && self.devices.iter().all(|d| d.retired())
            && self.mappings.iter().all(|m| m.discharged())
            && self.bindings.iter().all(|b| {
                !crate::iommu::dma::binding_has_mapping_dependency(b.cap, b.authority.incarnation)
            })
    }
    pub(super) fn retained_members_current<H: Hardware>(&self, r: &Runtime<H>) -> bool {
        !r.invalidated && r.probe.is_none()
            && self.root_pin.matches_authority_exact(ResId::new(self.root.res_id),self.root_authority)
            && r.objects.iter().any(|o|matches!(o,Object::Root(owner) if owner.cap==self.root && owner.authority==self.root_authority && owner.publication.is_some()))
            && self.bindings.iter().all(|b|b.matches(&r.objects))
            && r.objects.iter().filter(|o|matches!(o,Object::Binding{owner,..} if owner.authority.meta.owner==self.pid)).count()==self.bindings.len()
            && r.hardware.endpoint_command_context().is_some_and(|(inc,_)|inc.get()==self.reply.backend_incarnation)
            && inventory_digest(&r.endpoints).ok()==Some(self.reply.inventory_digest)
    }
    pub(super) fn prepared_observation(&self) -> activation::Reply {
        self.reply
    }
    pub(super) fn current_binding<H: Hardware>(&self, cap: Capability, r: &Runtime<H>) -> bool {
        self.bindings
            .iter()
            .any(|b| b.cap == cap && b.matches(&r.objects))
    }
    /// Authentication of the retained original owner, without a health claim.
    /// Safety revocation may use this after invalidation; admission still uses
    /// mapping_scope and its complete current healthy inventory/binding checks.
    pub(super) fn retained_owner_matches(
        &self,
        pid: u32,
        root: Capability,
        nonce: u64,
        guard: &IommuCapControlV2,
    ) -> bool {
        self.pid == pid
            && self.root == root
            && self.reply.nonce == nonce
            && guard.authority_for(root) == Some(self.root_authority)
            && self
                .root_pin
                .matches_authority_exact(ResId::new(root.res_id), self.root_authority)
    }
    pub(super) fn mapping_scope<H: Hardware>(
        &self,
        runtime: &Runtime<H>,
        guard: &IommuCapControlV2,
        pid: u32,
        root: Capability,
        nonce: u64,
        binding: Capability,
    ) -> bool {
        self.pid == pid
            && self.root == root
            && self.reply.nonce == nonce
            && self.matches(runtime, guard)
            && self
                .bindings
                .iter()
                .any(|b| b.cap == binding && b.matches(&runtime.objects))
    }
    pub(super) fn matches<H: Hardware>(
        &self,
        runtime: &Runtime<H>,
        guard: &IommuCapControlV2,
    ) -> bool {
        !runtime.invalidated && runtime.probe.is_none()
            && guard.authority_for(self.root) == Some(self.root_authority)
            && self.root_pin.matches_authority_exact(ResId::new(self.root.res_id), self.root_authority)
            && runtime.objects.iter().any(|o| matches!(o, Object::Root(owner)
                if owner.matches(self.pid, self.root, guard) && owner.authority == self.root_authority))
            && self.bindings.iter().all(|b| b.matches(&runtime.objects))
            && runtime.objects.iter().filter(|o| matches!(o, Object::Binding { owner, .. }
                if owner.authority.meta.owner == self.pid)).count() == self.bindings.len()
            && runtime.hardware.endpoint_command_context().is_some_and(|(inc, _)|
                inc.get() == self.reply.backend_incarnation)
            && inventory_digest(&runtime.endpoints).ok() == Some(self.reply.inventory_digest)
    }
}

fn inventory_digest(endpoints: &[EndpointInfo]) -> Result<[u8; 32], Error> {
    let mut ordered = Vec::new();
    ordered
        .try_reserve_exact(endpoints.len())
        .map_err(|_| Error::Capacity)?;
    ordered.extend(endpoints);
    ordered.sort_unstable_by_key(|e| e.endpoint);
    if ordered
        .windows(2)
        .any(|pair| pair[0].endpoint == pair[1].endpoint)
    {
        return Err(Error::Invalid);
    }
    let mut hash = Sha256::new();
    hash.update(b"kagiroi.iommu.activation.inventory.v2\0");
    hash.update((ordered.len() as u32).to_le_bytes());
    for e in ordered {
        hash.update(e.endpoint.to_le_bytes());
        hash.update(e.vendor.to_le_bytes());
        hash.update(e.device_id.to_le_bytes());
        hash.update([e.bus, e.device, e.function]);
        hash.update((e.reserved.len() as u32).to_le_bytes());
        for r in &e.reserved {
            hash.update([r.subtype]);
            hash.update(r.first.to_le_bytes());
            hash.update(r.last.to_le_bytes());
        }
    }
    Ok(hash.finalize().into())
}

impl<H: Hardware> Runtime<H> {
    pub(super) fn activation_prepare_v2(
        &mut self,
        pid: u32,
        request: activation::Request,
        guard: IommuCapControlV2,
        publish: impl FnOnce(&activation::Reply) -> bool,
    ) -> Result<(), Error> {
        if !request.canonical()
            || !matches!(request.operation, activation::PREPARE | activation::ABORT)
        {
            return Err(Error::Invalid);
        }
        let root_index = self.root(pid, request.root, &guard)?;
        if request.operation == activation::ABORT {
            let candidate = self.activation.as_ref().ok_or(Error::Invalid)?;
            if candidate.pid != pid
                || candidate.root != request.root
                || candidate.reply.nonce != request.nonce
            {
                return Err(Error::Permission);
            }
            if !candidate.matches(self, &guard) {
                return Err(Error::HardwareUnknown);
            }
            if !candidate.attempts.can_abort()
                || candidate.devices.iter().any(|d| !d.retired())
                || candidate.mappings.iter().any(|m| !m.discharged())
                || self.objects.iter().any(|o| {
                    matches!(o,Object::Mapping{activation_tag:Some(tag),..}
                    if tag.nonce.get()==request.nonce)
                })
            {
                return Err(Error::Busy);
            }
            let reply = activation::Reply {
                phase: activation::ABORTED,
                ..candidate.reply
            };
            if !publish(&reply) {
                return Err(Error::Invalid);
            }
            drop(self.activation.take());
            return Ok(());
        }
        if self.activation.is_some()
            || self.committed.is_some()
            || self.retired_activation.is_some()
            || self.probe.is_some()
            || !self.delegations.is_empty()
        {
            return Err(Error::Busy);
        }
        if self.invalidated
            || self.objects.iter().any(|o| match o {
                Object::Endpoint { quarantined, .. } | Object::Binding { quarantined, .. } => {
                    *quarantined
                }
                Object::Domain(d) => d.quarantined,
                Object::Mapping { .. } => true,
                Object::Root(_) => false,
            })
        {
            return Err(Error::Unavailable);
        }
        let count = request.binding_count as usize;
        if self
            .objects
            .iter()
            .filter(|o| {
                matches!(o, Object::Binding { owner, .. }
            if owner.authority.meta.owner == pid)
            })
            .count()
            != count
        {
            return Err(Error::Invalid);
        }
        let (incarnation, next_sequence) = self
            .hardware
            .endpoint_command_context()
            .ok_or(Error::Unavailable)?;
        let root_owner = self.objects[root_index].owner();
        let root_authority = root_owner.authority;
        let root_pin = RES_TABLE
            .pin_dependency_authority(ResId::new(request.root.res_id), root_authority)
            .map_err(|_| Error::Permission)?;
        let mut selected = Vec::new();
        selected
            .try_reserve_exact(count)
            .map_err(|_| Error::Capacity)?;
        selected.extend_from_slice(&request.bindings[..count]);
        selected.sort_unstable_by_key(|c| c.res_id);
        let mut bindings = Vec::<MappingBindingDependencyV2>::new();
        bindings
            .try_reserve_exact(count)
            .map_err(|_| Error::Capacity)?;
        let mut digest = Sha256::new();
        digest.update(b"kagiroi.iommu.activation.expected-bindings.v2\0");
        digest.update(pid.to_le_bytes());
        digest.update(request.root.res_id.to_le_bytes());
        digest.update(root_authority.incarnation.to_le_bytes());
        digest.update((count as u32).to_le_bytes());
        for cap in selected {
            let index = self.index(pid, cap, &guard)?;
            let Object::Binding {
                owner,
                endpoint_res,
                domain_res,
                domain,
                endpoint,
                endpoint_generation,
                commands: Some(commands),
                attached: true,
                quarantined: false,
            } = &self.objects[index]
            else {
                return Err(Error::Permission);
            };
            if !commands.matches_attached(
                *domain,
                *endpoint,
                *endpoint_generation,
                owner.generation(),
            ) {
                return Err(Error::HardwareUnknown);
            }
            let ack = commands.attach.command_identity();
            if crate::iommu::dma::binding_has_mapping_dependency(cap, owner.authority.incarnation) {
                return Err(Error::Busy);
            }
            if ack.backend_incarnation != incarnation
                || ack.sequence >= next_sequence
                || bindings.iter().any(|b| b.endpoint == *endpoint)
            {
                return Err(Error::HardwareUnknown);
            }
            let pin = RES_TABLE
                .pin_dependency_authority(ResId::new(cap.res_id), owner.authority)
                .map_err(|_| Error::Permission)?;
            let dependency = MappingBindingDependencyV2 {
                cap,
                authority: owner.authority,
                pin,
                endpoint_res: *endpoint_res,
                domain_res: *domain_res,
                domain: *domain,
                endpoint: *endpoint,
                endpoint_generation: *endpoint_generation,
            };
            if !dependency.matches(&self.objects) {
                return Err(Error::Permission);
            }
            digest.update(cap.res_id.to_le_bytes());
            digest.update(owner.authority.incarnation.to_le_bytes());
            digest.update(endpoint_res.to_le_bytes());
            digest.update(domain_res.to_le_bytes());
            digest.update(domain.domain_id().to_le_bytes());
            digest.update(domain.generation().get().to_le_bytes());
            digest.update(endpoint.to_le_bytes());
            digest.update(endpoint_generation.get().to_le_bytes());
            digest.update(ack.backend_incarnation.get().to_le_bytes());
            digest.update(ack.sequence.get().to_le_bytes());
            digest.update(ack.request_digest.as_bytes());
            bindings.push(dependency);
        }
        let nonce = self.next_activation.ok_or(Error::Capacity)?;
        // Even an output failure burns this nonce; partially observed data
        // cannot identify a later candidate. No hardware effect has occurred.
        self.next_activation = nonce.get().checked_add(1).and_then(NonZeroU64::new);
        let mut mappings = Vec::new();
        mappings
            .try_reserve_exact(activation::MAX_MAPPING_ATTEMPTS)
            .map_err(|_| Error::Capacity)?;
        let candidate = ActivationCandidateV2 {
            pid,
            root: request.root,
            root_authority,
            root_pin,
            bindings,
            mappings,
            attempts: super::activation_attempts::Ledger::new(nonce.get(), incarnation.get())?,
            devices: {
                let mut devices = Vec::new();
                devices
                    .try_reserve_exact(activation::MAX_BINDINGS)
                    .map_err(|_| Error::Capacity)?;
                devices
            },
            reply: activation::Reply {
                phase: activation::PREPARED,
                nonce: nonce.get(),
                backend_incarnation: incarnation.get(),
                endpoint_count: self.endpoints.len() as u32,
                binding_count: count as u32,
                inventory_digest: inventory_digest(&self.endpoints)?,
                expected_binding_digest: digest.finalize().into(),
            },
        };
        if !candidate.matches(self, &guard) {
            return Err(Error::Permission);
        }
        if !publish(&candidate.reply) {
            return Err(Error::Invalid);
        }
        self.activation = Some(candidate);
        Ok(())
    }
}

#[cfg(all(target_arch = "aarch64", not(test)))]
impl<H: Hardware> Runtime<H> {
    pub(super) fn activation_rejections_v2(
        &self,
        pid: u32,
        request: activation::Request,
        guard: &IommuCapControlV2,
        publish: impl FnOnce(&activation::RejectionAudit) -> bool,
    ) -> Result<(), Error> {
        if !request.canonical() || request.operation != activation::OBSERVE_REJECTIONS {
            return Err(Error::Invalid);
        }
        // Original-owner read remains possible for a retained failed audit. It
        // neither admits another mapping nor asserts candidate health.
        let c = self.activation.as_ref().ok_or(Error::Permission)?;
        if !c.retained_owner_matches(pid, request.root, request.nonce, guard) {
            return Err(Error::Permission);
        }
        let audit = c.attempts.retained_audit();
        if !audit.valid() {
            return Err(Error::HardwareUnknown);
        }
        if !publish(&audit) {
            return Err(Error::Invalid);
        }
        Ok(())
    }
    pub(super) fn activation_evidence_v2(
        &self,
        pid: u32,
        request: activation::Request,
        guard: &IommuCapControlV2,
        publish: impl FnOnce(&activation::Evidence) -> bool,
    ) -> Result<(), Error> {
        if !request.canonical() || request.operation != activation::OBSERVE_EVIDENCE {
            return Err(Error::Invalid);
        }
        self.root(pid, request.root, guard)?;
        let c = self.activation.as_ref().ok_or(Error::Permission)?;
        if !c.retained_owner_matches(pid, request.root, request.nonce, guard)
            || !c.matches(self, guard)
        {
            return Err(Error::Permission);
        }
        if c.devices.len()!=c.bindings.len() || c.devices.is_empty() || c.mappings.is_empty()
            || self.objects.iter().any(|o|matches!(o,Object::Mapping{activation_tag:Some(tag),..} if tag.nonce.get()==request.nonce)) {return Err(Error::Busy);}
        let (inc, next) = self
            .hardware
            .endpoint_command_context()
            .ok_or(Error::HardwareUnknown)?;
        if inc.get() != c.reply.backend_incarnation {
            return Err(Error::HardwareUnknown);
        }
        let mut route = Sha256::new();
        route.update(b"kagiroi.iommu.activation.command-acknowledged-route-model.v2\0");
        route.update(c.reply.inventory_digest);
        route.update(c.reply.expected_binding_digest);
        let mut first = u64::MAX;
        let mut last = 0;
        for binding in &c.bindings {
            let object = self
                .objects
                .iter()
                .find(|o| o.owner().cap == binding.cap)
                .ok_or(Error::HardwareUnknown)?;
            let Object::Binding {
                owner,
                domain,
                endpoint,
                endpoint_generation,
                commands: Some(commands),
                attached: true,
                quarantined: false,
                ..
            } = object
            else {
                return Err(Error::HardwareUnknown);
            };
            if !commands.matches_attached(
                *domain,
                *endpoint,
                *endpoint_generation,
                owner.generation(),
            ) {
                return Err(Error::HardwareUnknown);
            }
            let ack = commands.attach.command_identity();
            if ack.backend_incarnation != inc || ack.sequence >= next {
                return Err(Error::HardwareUnknown);
            }
            for value in [binding.cap.res_id, *endpoint, domain.domain_id()] {
                route.update(value.to_le_bytes());
            }
            for value in [
                owner.authority.incarnation,
                domain.generation().get(),
                endpoint_generation.get(),
                ack.sequence.get(),
            ] {
                route.update(value.to_le_bytes());
            }
            route.update(ack.request_digest.as_bytes());
            first = first.min(ack.sequence.get());
            last = last.max(ack.sequence.get());
        }
        let mut maps = Sha256::new();
        maps.update(b"kagiroi.iommu.activation.map-unmap-terminals.v2\0");
        maps.update((c.mappings.len() as u32).to_le_bytes());
        for history in &c.mappings {
            let (map, mapped, unmap, unmapped) = history.terminal().ok_or(Error::Busy)?;
            if map.identity.backend_incarnation != inc
                || unmap.identity.backend_incarnation != inc
                || unmap.identity.sequence >= next
            {
                return Err(Error::HardwareUnknown);
            }
            for value in [map.mapping.domain().domain_id()] {
                maps.update(value.to_le_bytes());
            }
            for value in [
                map.mapping.domain().generation().get(),
                map.mapping.mapping_generation().get(),
                map.mapping.iova(),
                map.mapping.pfn(),
                map.mapping.page_count(),
                map.identity.sequence.get(),
                unmap.identity.sequence.get(),
            ] {
                maps.update(value.to_le_bytes());
            }
            maps.update(map.mapping.perm().bits().to_le_bytes());
            maps.update(map.identity.request_digest.as_bytes());
            maps.update(unmap.identity.request_digest.as_bytes());
            // Exact-request validation in History::terminal precedes these data hashes.
            maps.update(
                mapped
                    .identity
                    .ok_or(Error::HardwareUnknown)?
                    .request_digest
                    .as_bytes(),
            );
            maps.update(
                unmapped
                    .identity
                    .ok_or(Error::HardwareUnknown)?
                    .request_digest
                    .as_bytes(),
            );
            first = first.min(map.identity.sequence.get());
            last = last.max(unmap.identity.sequence.get());
        }
        let mut devices = Sha256::new();
        devices.update(b"kagiroi.iommu.activation.retired-device-terminals.v2\0");
        let mut before = Sha256::new();
        let mut after = Sha256::new();
        let mut denied = Sha256::new();
        before.update(b"kagiroi.iommu.activation.positive-ram-set.v2\0");
        after.update(b"kagiroi.iommu.activation.positive-ram-set.v2\0");
        denied.update(b"kagiroi.iommu.activation.denied-audit-set.v2\0");
        let (mut positive_count, mut denied_count) = (0, 0);
        for slot in &c.devices {
            let terminal = slot.terminal_observation().ok_or(Error::Busy)?;
            if !c.bindings.iter().any(|b| b.cap == terminal.request.binding)
                || c.mappings
                    .iter()
                    .filter(|h| {
                        h.terminal_matches(
                            terminal.request.binding,
                            terminal.request.mapping,
                            terminal.data.mapping_generation,
                        )
                    })
                    .count()
                    != 1
            {
                return Err(Error::HardwareUnknown);
            }
            let scope = terminal.data.encode();
            devices.update(scope);
            devices.update([u8::from(terminal.denied)]);
            for value in [
                terminal.request.binding.res_id,
                terminal.request.mapping.res_id,
                terminal.request.guard.res_id,
            ] {
                devices.update(value.to_le_bytes());
            }
            devices.update(terminal.ram_before.as_bytes());
            devices.update(terminal.ram_after.as_bytes());
            devices.update(terminal.fault_digest);
            if terminal.denied {
                denied_count += 1;
                denied.update(terminal.fault_digest);
            } else {
                positive_count += 1;
                before.update(scope);
                after.update(scope);
                before.update(terminal.ram_before.as_bytes());
                after.update(terminal.ram_after.as_bytes());
            }
        }
        let rejections = c.attempts.complete_audit().ok_or(Error::Busy)?;
        let evidence = activation::Evidence {
            rejection_count: rejections.count,
            rejection_mask: rejections.mask,
            rejection_audit_digest: Sha256::digest(rejections.encode()).into(),
            nonce: request.nonce,
            backend: inc.get(),
            owner_pid: pid,
            root_resource: request.root.res_id,
            root_incarnation: c.root_authority.incarnation,
            binding_count: c.bindings.len() as u32,
            endpoint_count: c.reply.endpoint_count,
            mapping_count: c.mappings.len() as u32,
            retired_mappings: c.mappings.len() as u32,
            device_count: c.devices.len() as u32,
            retired_devices: c.devices.len() as u32,
            inventory_digest: c.reply.inventory_digest,
            expected_binding_digest: c.reply.expected_binding_digest,
            command_acknowledged_route_model_digest: route.finalize().into(),
            map_terminal_digest: maps.finalize().into(),
            device_terminal_digest: devices.finalize().into(),
            positive_ram_before_digest: before.finalize().into(),
            positive_ram_after_digest: after.finalize().into(),
            denied_audits_digest: denied.finalize().into(),
            positive_count,
            denied_count,
            first_command: first,
            last_command: last,
            next_command: next.get(),
        };
        if !evidence.valid() {
            return Err(Error::Busy);
        }
        if !publish(&evidence) {
            return Err(Error::Invalid);
        }
        Ok(())
    }
}
