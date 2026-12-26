//! Candidate-bound bootstrap mapping. This never constructs normal DMA authority.
use super::*;
use abi::iommu_activation as wire;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct Tag {
    pub(super) nonce: NonZeroU64,
    slot: usize,
}
/// Private one-use permit. Request data alone never constructs this value.
pub(super) struct Permit {
    tag: Tag,
    pid: u32,
    root: Capability,
    binding: Capability,
}
pub(super) struct History {
    binding: Capability,
    mapping: Option<Capability>,
    identity: Option<IommuMappingIdentityV2>,
    map: Option<(IommuCommandRequestV2, Option<IommuCommandResultV2>)>,
    unmap: Option<(IommuCommandRequestV2, Option<IommuCommandResultV2>)>,
    retired: bool,
    rejected: bool,
}
impl History {
    pub(super) fn retired_token(&self, binding: Capability, mapping: Capability) -> bool {
        self.binding == binding
            && self.mapping == Some(mapping)
            && self.retired
            && self.terminal().is_some()
    }
    #[cfg(all(target_arch = "aarch64", not(test)))]
    pub(super) fn terminal_matches(
        &self,
        binding: Capability,
        mapping: Capability,
        generation: u64,
    ) -> bool {
        self.binding == binding
            && self.mapping == Some(mapping)
            && self
                .identity
                .is_some_and(|id| id.mapping_generation().get() == generation)
            && self.terminal().is_some()
    }
    pub(super) fn discharged(&self) -> bool {
        self.retired || self.rejected
    }
    pub(super) fn terminal(
        &self,
    ) -> Option<(
        IommuCommandRequestV2,
        IommuCommandResultV2,
        IommuCommandRequestV2,
        IommuCommandResultV2,
    )> {
        if !self.retired {
            return None;
        }
        let (map, map_result) = self.map?;
        let (unmap, unmap_result) = self.unmap?;
        let map_result = map_result?;
        let unmap_result = unmap_result?;
        (map.operation == IommuCommandOperationV2::Map
            && unmap.operation == IommuCommandOperationV2::Unmap
            && map.mapping == unmap.mapping
            && map.identity.backend_incarnation == unmap.identity.backend_incarnation
            && map.identity.sequence < unmap.identity.sequence
            && map_result.validate_exact_request(map).is_ok()
            && unmap_result.validate_exact_request(unmap).is_ok()
            && map_result.effect == IommuCommandEffectV2::Committed
            && unmap_result.effect == IommuCommandEffectV2::Committed
            && map_result.activation_health == IommuActivationHealthV2::Healthy
            && unmap_result.activation_health == IommuActivationHealthV2::Healthy)
            .then_some((map, map_result, unmap, unmap_result))
    }
}
impl Permit {
    pub(super) fn tag(&self) -> Tag {
        self.tag
    }
    pub(super) fn current<H: Hardware>(
        &self,
        runtime: &Runtime<H>,
        guard: &IommuCapControlV2,
        pid: u32,
        root: Capability,
        binding: Capability,
    ) -> bool {
        self.pid == pid
            && self.root == root
            && self.binding == binding
            && runtime.activation.as_ref().is_some_and(|c| {
                c.mapping_scope(runtime, guard, pid, root, self.tag.nonce.get(), binding)
                    && c.mappings
                        .get(self.tag.slot)
                        .is_some_and(|h| h.binding == binding && h.map.is_none() && !h.discharged())
            })
    }
}
impl<H: Hardware> Runtime<H> {
    pub(super) fn record_activation_map_attempt(
        &mut self,
        tag: Tag,
        cap: Capability,
        mapping: IommuMappingIdentityV2,
        request: IommuCommandRequestV2,
    ) -> Result<(), Error> {
        let h = self
            .activation
            .as_mut()
            .and_then(|c| c.mappings.get_mut(tag.slot))
            .ok_or(Error::Permission)?;
        if h.map.is_some() || h.discharged() {
            return Err(Error::Permission);
        }
        h.mapping = Some(cap);
        h.identity = Some(mapping);
        h.map = Some((request, None));
        Ok(())
    }
    pub(super) fn record_activation_map_result(
        &mut self,
        tag: Tag,
        observed: IommuCommandResultV2,
        result: IommuCommandResultV2,
    ) {
        let h = self
            .activation
            .as_mut()
            .and_then(|c| c.mappings.get_mut(tag.slot))
            .expect("retained activation mapping history");
        h.map
            .as_mut()
            .expect("MAP recorded before hardware effect")
            .1 = Some(observed);
        h.rejected = matches!(
            result.effect,
            IommuCommandEffectV2::RejectedNoRequestedEffect(_)
        ) && result.activation_health == IommuActivationHealthV2::Healthy;
    }
    pub(super) fn activation_mapping_v2(
        &mut self,
        pid: u32,
        request: wire::MappingRequest,
        pages: &[Capability],
        mut guard: IommuCapControlV2,
        publish: impl FnOnce(&wire::MappingReply) -> bool,
    ) -> Result<(), Error> {
        #[cfg(all(target_arch = "aarch64", not(test)))]
        if !self
            .activation
            .as_ref()
            .is_some_and(|c| c.attempts.pending_matches(pid, request))
        {
            return Err(Error::Permission);
        }
        if !request.canonical() || request.page_count as usize != pages.len() {
            return Err(Error::Invalid);
        }
        self.root(pid, request.root, &guard)?;
        let candidate = self.activation.as_ref().ok_or(Error::Permission)?;
        if !candidate.mapping_scope(
            self,
            &guard,
            pid,
            request.root,
            request.nonce,
            request.binding,
        ) {
            return Err(Error::Permission);
        }
        if candidate.devices.iter().any(|device| !device.retired()) {
            return Err(Error::Busy);
        }
        if request.operation == wire::MAP {
            // One shared immutable validator, before History or RES reservation.
            // The real executor repeats it under the same CAP/Runtime custody.
            self.validate_owned_pages(pid, request.root, request.binding, pages, &guard)?;
            if candidate.mappings.len() == wire::MAX_MAPPING_ATTEMPTS {
                return Err(Error::Capacity);
            }
            let slot = candidate.mappings.len();
            let tag = Tag {
                nonce: NonZeroU64::new(request.nonce).ok_or(Error::Invalid)?,
                slot,
            };
            self.activation.as_mut().unwrap().mappings.push(History {
                binding: request.binding,
                mapping: None,
                identity: None,
                map: None,
                unmap: None,
                retired: false,
                rejected: false,
            });
            let permit = Permit {
                tag,
                pid,
                root: request.root,
                binding: request.binding,
            };
            let result = self.map_owned_pages_permitted(
                pid,
                request.root,
                request.binding,
                pages,
                guard,
                Some(permit),
            );
            let reply = match result {
                Ok(reply) => reply,
                Err(error) => {
                    // Errors before a hardware request own no mapping effect.
                    let h = &mut self.activation.as_mut().unwrap().mappings[slot];
                    if h.map.is_none() {
                        h.rejected = true;
                    }
                    return Err(error);
                }
            };
            let mi = self
                .objects
                .iter()
                .position(|o| o.owner().cap == reply.control.capability)
                .ok_or(Error::Permission)?;
            let data = self.activation_mapping_reply(request, mi)?;
            if !publish(&data) {
                self.invalidated = true;
                return Err(Error::HardwareUnknown);
            }
            return Ok(());
        }
        let mi = self.index(pid, request.mapping, &guard)?;
        let (identity, tag) = match &self.objects[mi] {
            Object::Mapping {
                binding_res,
                identity,
                activation_tag: Some(tag),
                quarantined: false,
                ..
            } if *binding_res == request.binding.res_id && tag.nonce.get() == request.nonce => {
                (*identity, *tag)
            }
            _ => return Err(Error::Permission),
        };
        let h = self
            .activation
            .as_ref()
            .unwrap()
            .mappings
            .get(tag.slot)
            .ok_or(Error::Permission)?;
        if h.mapping != Some(request.mapping)
            || h.identity != Some(identity)
            || h.binding != request.binding
            || h.discharged()
        {
            return Err(Error::Permission);
        }
        match request.operation {
            wire::UNMAP => {
                let result = self.unmap_retained_mapping(mi);
                if let Object::Mapping { commands, .. } = &self.objects[mi] {
                    let (_, _, unmap) = commands.observed_data();
                    self.activation.as_mut().unwrap().mappings[tag.slot].unmap = unmap;
                }
                result?;
                let data = self.activation_mapping_reply(request, mi)?;
                if !publish(&data) {
                    self.invalidated = true;
                    return Err(Error::HardwareUnknown);
                }
                Ok(())
            }
            wire::RETIRE => {
                let data = self.activation_mapping_reply(request, mi)?;
                let owner = self.objects[mi].owner_mut();
                guard
                    .retire_exact(
                        owner.publication.as_mut().ok_or(Error::Permission)?,
                        &mut owner.pin,
                    )
                    .map_err(|_| Error::Busy)?;
                drop(self.objects.swap_remove(mi));
                self.activation.as_mut().unwrap().mappings[tag.slot].retired = true;
                if !publish(&data) {
                    self.invalidated = true;
                    return Err(Error::HardwareUnknown);
                }
                Ok(())
            }
            _ => Err(Error::Invalid),
        }
    }
    fn activation_mapping_reply(
        &self,
        request: wire::MappingRequest,
        mi: usize,
    ) -> Result<wire::MappingReply, Error> {
        let Object::Mapping {
            owner,
            identity,
            commands,
            mapped,
            quarantined: false,
            ..
        } = &self.objects[mi]
        else {
            return Err(Error::Permission);
        };
        let command = if request.operation == wire::MAP {
            if !mapped {
                return Err(Error::Permission);
            }
            commands.map_identity(*identity)
        } else {
            if *mapped {
                return Err(Error::Busy);
            }
            commands.retired_identity(*identity)
        }
        .ok_or(Error::Permission)?;
        Ok(wire::MappingReply {
            operation: request.operation,
            nonce: request.nonce,
            mapping: owner.cap,
            iova: identity.iova(),
            mapping_generation: identity.mapping_generation().get(),
            page_count: identity.page_count() as u32,
            state: request.operation,
            backend_incarnation: command.backend_incarnation.get(),
            command_sequence: command.sequence.get(),
            command_digest: *command.request_digest.as_bytes(),
        })
    }
}
