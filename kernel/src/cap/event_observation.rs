use super::*;

impl ExactCapabilityMutationAuthorityV1 {
    /// Read-only access through the captured holder/RES custody. Observation
    /// cannot issue input policy or process-exit permission.
    pub(crate) fn observe_eventtx(
        &self,
        pid: u32,
        namespace: NamespaceId,
        request: abi::eventtx::EventTxObserveRequestV1,
    ) -> Option<abi::eventtx::EventTxObserveReplyV1> {
        if !request.canonical() || namespace.is_unbound() || self.bindings.len() != 1 {
            return None;
        }
        let expected = ExactCapabilityMutationRequestV1::scoped(
            pid,
            request.capability,
            crate::cap::Rights::R.bits(),
            namespace,
            CapabilityDomain::PID,
        );
        if self.bindings[0].request != expected || !self.revalidate_all() {
            return None;
        }
        let authority = self.authority_for(request.capability)?;
        let slot = self
            ._capability_guard
            ._guard
            .table(pid)?
            .get(request.capability.res_id)?;
        let stats = crate::event::tx::query_stats_authenticated(request.capability, authority)?;
        let reply = abi::eventtx::EventTxObserveReplyV1 {
            version: abi::eventtx::OBSERVE_VERSION_V1,
            size: core::mem::size_of::<abi::eventtx::EventTxObserveReplyV1>() as u16,
            flags: 0,
            capability: request.capability,
            resource_incarnation: authority.incarnation,
            publication_epoch: slot.publication_epoch,
            stats,
        };
        reply.canonical_for(&request).then_some(reply)
    }
}
