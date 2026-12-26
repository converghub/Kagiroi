//! Exact attempted requests and raw completions. No activation constructor.
use super::*;
use crate::iommu::backend::IommuCommandRequestV2;

struct UnmapAttempt {
    request: IommuCommandRequestV2,
    observed: Option<IommuCommandResultV2>,
}
pub(super) struct MappingCommandReceiptsV2 {
    map: IommuCommandRequestV2,
    observed_map: IommuCommandResultV2,
    unmap: Option<UnmapAttempt>,
}
fn committed(request: IommuCommandRequestV2, observed: IommuCommandResultV2) -> bool {
    observed.validate_exact_request(request).is_ok()
        && observed.effect == IommuCommandEffectV2::Committed
        && observed.activation_health == IommuActivationHealthV2::Healthy
}
impl MappingCommandReceiptsV2 {
    pub(super) fn observed_data(
        &self,
    ) -> (
        IommuCommandRequestV2,
        IommuCommandResultV2,
        Option<(IommuCommandRequestV2, Option<IommuCommandResultV2>)>,
    ) {
        (
            self.map,
            self.observed_map,
            self.unmap.as_ref().map(|u| (u.request, u.observed)),
        )
    }
    pub(super) fn attempted_map(
        request: IommuCommandRequestV2,
        observed: IommuCommandResultV2,
    ) -> Self {
        Self {
            map: request,
            observed_map: observed,
            unmap: None,
        }
    }
    pub(super) fn map_identity(
        &self,
        mapping: IommuMappingIdentityV2,
    ) -> Option<IommuCommandIdentityV2> {
        (self.map.operation == IommuCommandOperationV2::Map
            && self.map.mapping == mapping
            && self.unmap.is_none()
            && committed(self.map, self.observed_map))
        .then_some(self.map.identity)
    }
    pub(super) fn begin_unmap(&mut self, request: IommuCommandRequestV2) -> bool {
        if self.map_identity(request.mapping).is_none()
            || request.operation != IommuCommandOperationV2::Unmap
            || request.identity.backend_incarnation != self.map.identity.backend_incarnation
            || request.identity.sequence <= self.map.identity.sequence
            || request.validate_digest().is_err()
        {
            return false;
        }
        self.unmap = Some(UnmapAttempt {
            request,
            observed: None,
        });
        true
    }
    pub(super) fn finish_unmap(
        &mut self,
        request: IommuCommandRequestV2,
        observed: IommuCommandResultV2,
    ) -> bool {
        let Some(unmap) = self.unmap.as_mut() else {
            return false;
        };
        if unmap.request != request || unmap.observed.is_some() {
            return false;
        }
        unmap.observed = Some(observed);
        committed(request, observed)
    }
    pub(super) fn retired_identity(
        &self,
        mapping: IommuMappingIdentityV2,
    ) -> Option<IommuCommandIdentityV2> {
        let unmap = self.unmap.as_ref()?;
        (self.map.operation == IommuCommandOperationV2::Map
            && self.map.mapping == mapping
            && committed(self.map, self.observed_map)
            && unmap.request.operation == IommuCommandOperationV2::Unmap
            && unmap.request.mapping == mapping
            && unmap.request.identity.backend_incarnation == self.map.identity.backend_incarnation
            && unmap.request.identity.sequence > self.map.identity.sequence
            && committed(unmap.request, unmap.observed?))
        .then_some(unmap.request.identity)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn request(op: IommuCommandOperationV2, seq: u64) -> IommuCommandRequestV2 {
        let mapping = IommuMappingIdentityV2::new(
            IommuDomainIdentityV2::for_test(7, 11),
            NonZeroU64::new(13).unwrap(),
            0x4000,
            8,
            1,
            abi::iommu::IommuPerm::R | abi::iommu::IommuPerm::W | abi::iommu::IommuPerm::DMA,
        );
        IommuCommandRequestV2::new(NonZeroU64::MIN, NonZeroU64::new(seq).unwrap(), op, mapping)
    }
    #[test]
    fn map_and_unmap_remain_distinct_and_terminal_cannot_repeat() {
        let map = request(IommuCommandOperationV2::Map, 3);
        let unmap = request(IommuCommandOperationV2::Unmap, 7);
        let mut owner = MappingCommandReceiptsV2::attempted_map(
            map,
            IommuCommandResultV2::committed(map.identity),
        );
        assert_eq!(owner.map_identity(map.mapping), Some(map.identity));
        assert!(owner.begin_unmap(unmap));
        assert_eq!(owner.map_identity(map.mapping), None);
        assert_eq!(owner.retired_identity(map.mapping), None);
        assert!(owner.finish_unmap(unmap, IommuCommandResultV2::committed(unmap.identity)));
        assert_eq!(owner.retired_identity(map.mapping), Some(unmap.identity));
        assert!(!owner.begin_unmap(unmap));
        assert!(!owner.finish_unmap(unmap, IommuCommandResultV2::committed(unmap.identity)));
    }

    #[test]
    fn wrong_unmap_request_is_mutation_zero_and_unknown_completion_cannot_replay() {
        let map = request(IommuCommandOperationV2::Map, 3);
        let unmap = request(IommuCommandOperationV2::Unmap, 7);
        let wrong_mapping = IommuMappingIdentityV2::new(
            map.mapping.domain(),
            map.mapping.mapping_generation(),
            map.mapping.iova(),
            map.mapping.pfn() + 1,
            map.mapping.page_count(),
            map.mapping.perm(),
        );
        for wrong in [
            IommuCommandRequestV2::new(
                map.identity.backend_incarnation,
                unmap.identity.sequence,
                unmap.operation,
                wrong_mapping,
            ),
            request(IommuCommandOperationV2::Map, 7),
            request(IommuCommandOperationV2::Unmap, 3),
            IommuCommandRequestV2::new(
                NonZeroU64::new(2).unwrap(),
                unmap.identity.sequence,
                unmap.operation,
                unmap.mapping,
            ),
        ] {
            let mut owner = MappingCommandReceiptsV2::attempted_map(
                map,
                IommuCommandResultV2::committed(map.identity),
            );
            assert!(!owner.begin_unmap(wrong));
            assert_eq!(owner.map_identity(map.mapping), Some(map.identity));
        }
        let mut owner = MappingCommandReceiptsV2::attempted_map(
            map,
            IommuCommandResultV2::committed(map.identity),
        );
        assert!(owner.begin_unmap(unmap));
        let mut foreign = IommuCommandResultV2::committed(unmap.identity);
        foreign.identity.as_mut().unwrap().request_digest = abi::proof::Digest256::zero();
        assert!(!owner.finish_unmap(unmap, foreign));
        assert_eq!(owner.unmap.as_ref().unwrap().observed, Some(foreign));
        assert_eq!(owner.retired_identity(map.mapping), None);
        assert!(!owner.begin_unmap(unmap));
    }
}
