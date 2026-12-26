// Separate semantic mode on the original retained two-page/ArtifactStream
// custody. Formal outer ACK advances only after Display's real inner ACK.
struct TargetWindow {
    generation: u64,
    pages_digest: abi::proof::Digest256,
    scope: Option<target::Scope>,
    next: u64,
    record: Option<target::Record>,
    semantic: Option<libos_common::mac_graphics_interaction_window::WindowV1>,
    cpu_ack_published: bool,
    failed: bool,
}
impl TargetWindow {
    fn new(generation: u64, pages_digest: abi::proof::Digest256) -> Self {
        Self {
            generation,
            pages_digest,
            scope: None,
            next: 1,
            record: None,
            semantic: None,
            cpu_ack_published: false,
            failed: false,
        }
    }
    fn validate_and_retain(
        &mut self,
        record: target::Record,
    ) -> Result<alloc::vec::Vec<u8>, &'static str> {
        if self.record.is_some() || record.sequence != self.next {
            return Err("interaction_target_record_gap_or_pending");
        }
        if self.semantic.is_none() {
            self.semantic = libos_common::mac_graphics_interaction_window::WindowV1::new(
                self.scope.ok_or("interaction_challenge_missing")?,
            );
        }
        if record.kind == target::FAILED {
            let failure = libos_common::mac_graphics_frame::decode_interaction_failure(
                &record.payload[..record.length],
            )
            .ok_or("interaction_failure_wire_invalid")?
            .0;
            let scope = self.scope.ok_or("interaction_challenge_missing")?;
            if failure.prior_sequence + 1 != record.sequence
                || !(failure.scope == scope || failure.scope.same_challenge(&scope))
            {
                return Err("interaction_failure_scope_invalid");
            }
            self.failed = true;
        } else {
            self.semantic
                .as_mut()
                .ok_or("interaction_challenge_invalid")?
                .observe(&record)
                .map_err(|_| "interaction_record_chain_invalid")?;
        }
        let bytes = record.encode().ok_or("interaction_record_encode_invalid")?;
        self.record = Some(record);
        Ok(bytes)
    }
    fn publish_cpu_ack_with(
        &mut self,
        publish: impl FnOnce(&target::Record) -> Result<(), ()>,
    ) -> Result<(), &'static str> {
        let record = self
            .record
            .as_ref()
            .ok_or("interaction_pending_record_missing")?;
        if !self.cpu_ack_published {
            publish(record).map_err(|_| "interaction_cpu_ack_failed")?;
            self.cpu_ack_published = true;
        }
        Ok(())
    }
    fn validate_parent_final(
        &self,
        receipt: libos_common::mac_graphics_interaction_final::Receipt,
    ) -> Result<[u8; libos_common::mac_graphics_interaction_final::BYTES], &'static str> {
        let semantic = self
            .semantic
            .as_ref()
            .ok_or("interaction_semantic_missing")?;
        let (parent, digest) = semantic.parent.ok_or("interaction_parent_missing")?;
        if self.failed
            || self.next != target::FINAL_SEQUENCE + 1
            || self.record.is_some()
            || !semantic.complete()
            || !receipt.valid()
            || receipt.parent != parent
            || receipt.parent_digest != digest
        {
            return Err("interaction_parent_final_binding_invalid");
        }
        if let Some(span) = receipt.orchestrator {
            let frame = semantic.frame.ok_or("interaction_last_frame_missing")?.0;
            if !span.matches(
                frame.evidence.gtk.pid,
                frame.evidence.gtk.request_seq,
                frame.evidence.gtk.request_trace,
            ) {
                return Err("interaction_orchestrator_scope_invalid");
            }
        }
        Ok(receipt.encode())
    }
}

#[cfg(test)]
mod cpu_unmap_relay_tests {
    use super::*;
    use libos_common::mac_graphics_frame as m;
    #[test]
    fn cpu_unmap_failure_keeps_original_record_until_one_real_ack_publication() {
        use core::cell::Cell;
        let scope = target::Scope {
            target_pid: 2,
            namespace: libos_common::spawn_policy::display_bootstrap_pid_namespace_v1().raw(),
            export_generation: 1,
            nonce: 1,
            domain_epoch: 1,
            grant_generation: 1,
            export_identity: abi::proof::Digest256([1; 32]),
            pages_digest: abi::proof::Digest256([2; 32]),
            commit_digest: abi::proof::Digest256([3; 32]),
            address_root: 4096,
            prior_host_commit: 3,
            prior_record_cursor: 456,
            prior_guest_ack_cursor: 288,
            expected_gpu: wire::CohortBindingV1 {
                binding_resource: 0xf0000013,
                endpoint: 40,
                binding_generation: 1,
                hardware_domain: 3,
                purpose: abi::iommu_bootinfo::PURPOSE_DISPLAY,
                domain_generation: 1,
            },
        };
        for mapping in [
            m::CpuMappingUnmapKindV1::Backing,
            m::CpuMappingUnmapKindV1::Config,
        ] {
            for corrupt in [false, true] {
                let status = m::CloseFailureV1::cpu_unmap_errno(mapping, -16).unwrap();
                let failure = target::Failure {
                    scope,
                    code: 1,
                    prior_sequence: 2,
                    preparation: None,
                };
                let wait = libos_common::mac_graphics_gtk_surface::GtkWaitGuardV1::unsupported_abi(
                    4103, 9, 18,
                )
                .unwrap();
                let mut body = m::encode_interaction_failure(
                    failure,
                    status.stage,
                    status.reason,
                    None,
                    None,
                    None,
                    None,
                    wait,
                    None,
                    None,
                )
                .unwrap();
                if corrupt {
                    body[target::Failure::BYTES + 12..target::Failure::BYTES + 16]
                        .copy_from_slice(&0u32.to_le_bytes());
                }
                let mut record = target::Record {
                    sequence: 3,
                    kind: target::FAILED,
                    length: body.len(),
                    digest: target::record_digest(3, target::FAILED, &body),
                    payload: [0; target::MAX_PAYLOAD],
                };
                record.payload[..body.len()].copy_from_slice(&body);
                let original = record.encode().unwrap();
                let mut window = TargetWindow::new(1, scope.pages_digest);
                let mut challenge = scope;
                challenge.address_root = 0;
                window.scope = Some(challenge);
                window.next = 3;
                if corrupt {
                    assert!(window.validate_and_retain(record).is_err());
                    assert!(window.record.is_none() && !window.cpu_ack_published);
                } else {
                    assert_eq!(window.validate_and_retain(record).unwrap(), original);
                    assert!(window.failed && window.record.is_some());
                    assert_eq!(window.record.as_ref().unwrap().encode().unwrap(), original);
                    let calls = Cell::new(0);
                    for _ in 0..2 {
                        window
                            .publish_cpu_ack_with(|retained| {
                                assert_eq!(retained.encode().unwrap(), original);
                                calls.set(calls.get() + 1);
                                Ok(())
                            })
                            .unwrap();
                    }
                    assert_eq!(calls.get(), 1);
                    assert_eq!(window.next, 3);
                    assert!(!window.semantic.as_ref().unwrap().complete());
                }
            }
        }
    }
}
