//! Rights-reduced EventTx publication. No service/retirement policy here.
use super::*;
use crate::cap::res_table::{RES_TABLE_SIZE, ResDependencyPinV1};
use abi::eventtx::{EventTxProjectionRequestV1, PROJECTION_PREVIEW_V1};
type Pin = ResDependencyPinV1<'static, RES_TABLE_SIZE>;

pub(crate) struct EventTxProjectionCapControlV1 {
    guard: Option<MutexGuard<'static, CapTableSet>>,
    pins: Vec<Pin>,
    projected: Capability,
    target_pid: Option<u32>,
    target_namespace: NamespaceId,
    operation: u16,
    expected_epoch: u64,
}

pub(crate) struct EventTxProjectionOutputV1 {
    reservation: CapTableHiddenPublicationReservationV1,
    _pins: Vec<Pin>,
}

impl EventTxProjectionCapControlV1 {
    pub(crate) fn capture(
        pid: u32,
        namespace: NamespaceId,
        target_namespace: NamespaceId,
        request: EventTxProjectionRequestV1,
    ) -> Option<Self> {
        let operands = Self::operands(pid, namespace, target_namespace, request)?;
        let captured = ExactCapabilityMutationAuthorityV1::capture(&operands)?;
        Self::from_captured(captured, pid, namespace, target_namespace, request)
    }

    fn operands(
        pid: u32,
        namespace: NamespaceId,
        target_namespace: NamespaceId,
        request: EventTxProjectionRequestV1,
    ) -> Option<Vec<ExactCapabilityMutationRequestV1>> {
        if pid == 0 || namespace.is_unbound() || !request.canonical() {
            return None;
        }
        let mut operands = Vec::new();
        operands.try_reserve_exact(2).ok()?;
        operands.push(ExactCapabilityMutationRequestV1::scoped(
            pid,
            request.source,
            crate::cap::Rights::D.bits(),
            namespace,
            CapabilityDomain::PID,
        ));
        if request.operation != PROJECTION_PREVIEW_V1 {
            let target = ResId::new(request.target_root.res_id).payload();
            if target == pid || target_namespace.is_unbound() {
                return None;
            }
            operands.push(ExactCapabilityMutationRequestV1::scoped(
                target,
                request.target_root,
                crate::cap::Rights::M.bits(),
                target_namespace,
                CapabilityDomain::PID,
            ));
        }
        Some(operands)
    }

    /// Consume the architecture's existing Root/address custody without a
    /// second CAP/RES acquisition. The exact operand set remains mandatory.
    pub(crate) fn from_captured(
        captured: ExactCapabilityMutationAuthorityV1,
        pid: u32,
        namespace: NamespaceId,
        target_namespace: NamespaceId,
        request: EventTxProjectionRequestV1,
    ) -> Option<Self> {
        let operands = Self::operands(pid, namespace, target_namespace, request)?;
        if captured.bindings.len() != operands.len()
            || !operands.iter().all(|operand| {
                captured
                    .bindings
                    .iter()
                    .any(|binding| binding.request == *operand)
            })
            || !captured.revalidate_all()
        {
            return None;
        }
        let target_pid = (request.operation != PROJECTION_PREVIEW_V1)
            .then(|| ResId::new(request.target_root.res_id).payload());
        let source_authority = captured.authority_for(request.source)?;
        if source_authority.meta.owner != pid
            || target_pid.is_some_and(|target| {
                captured
                    .authority_for(request.target_root)
                    .is_none_or(|authority| authority.meta.owner != target)
            })
        {
            return None;
        }
        let projected = crate::cap::sign_projection_with_pinned_authority(
            request.source,
            request.rights,
            source_authority,
        )?;
        Some(Self {
            guard: Some(captured._capability_guard._guard),
            pins: captured.resource_pins,
            projected,
            target_pid,
            target_namespace,
            operation: request.operation,
            expected_epoch: request.publication_epoch,
        })
    }

    /// Proposal data only; this neither inserts nor replaces a holder slot.
    pub(crate) const fn projection(&self) -> Capability {
        self.projected
    }

    pub(crate) fn reserve_publish(mut self) -> Result<EventTxProjectionOutputV1, CapTableError> {
        if self.operation != abi::eventtx::PROJECTION_PUBLISH_V1 {
            return Err(CapTableError);
        }
        let target = self.target_pid.ok_or(CapTableError)?;
        let guard = self.guard.take().ok_or(CapTableError)?;
        let reservation = reserve_hidden_publication_with_guard(
            guard,
            target,
            self.projected,
            self.target_namespace,
            CapabilityDomain::PID,
            true,
        )?;
        Ok(EventTxProjectionOutputV1 {
            reservation,
            _pins: self.pins,
        })
    }

    pub(crate) fn withdraw_exact(mut self) -> Result<(), CapTableError> {
        if self.operation != abi::eventtx::PROJECTION_WITHDRAW_V1 {
            return Err(CapTableError);
        }
        let target = self.target_pid.ok_or(CapTableError)?;
        let mut guard = self.guard.take().ok_or(CapTableError)?;
        let table = guard.table(target).ok_or(CapTableError)?;
        let index = table
            .resource_slot_index(self.projected.res_id)
            .ok_or(CapTableError)?;
        let slot = table.slots[index];
        if slot.cap != self.projected
            || slot.namespace != self.target_namespace
            || slot.domain != CapabilityDomain::PID
            || slot.publication_epoch != self.expected_epoch
        {
            return Err(CapTableError);
        }
        guard.tables[pid_index(target)].slots[index] = CapSlot::vacant();
        Ok(())
    }
}

impl EventTxProjectionOutputV1 {
    pub(crate) fn publication_epoch(&self) -> u64 {
        self.reservation.reserved_slot.publication_epoch
    }
    pub(crate) fn commit_infallible(self) {
        self.reservation.commit_infallible();
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::{
        CAP_TABLE_TEST_LOCK, activate, iommu_test_holder, reset_test_tables,
    };
    use super::*;
    use crate::cap::table::EventTxProjectionCapControlV1;

    fn fixture(run: impl FnOnce(u32, NamespaceId, u32, Capability, Capability)) {
        let _serial = CAP_TABLE_TEST_LOCK.lock();
        let _resources = crate::cap::res_table::lock_shared_res_table_test_fixture();
        iommu_test_holder(|pid, namespace| {
            let target = pid + 1;
            reset_test_tables(&[target]);
            assert!(crate::sched::config::claim_generation(target));
            assert!(crate::sched::config::publish_generation(target));
            crate::namespace::assign(target, abi::namespace::NamespaceConfig::root()).unwrap();
            activate(&mut CAP_TABLES.lock(), target);
            let event = crate::event::tx::prepare_create_event(pid, 1, 1, pid).unwrap();
            let source = event.capability();
            let publication = insert_with_publication_custody(
                pid,
                source,
                namespace,
                CapabilityDomain::PID,
                true,
            )
            .unwrap();
            event
                .compose_capability_publication(publication)
                .commit_infallible();
            let res = ResId::make(abi::proc::ENV_ROOT_RESOURCE_TYPE, target);
            crate::RES_TABLE.claim(res, target).unwrap();
            let rights = abi::proc::ENV_ROOT_CAPABILITY_RIGHTS_V1;
            let root = Capability {
                res_id: res.0,
                rights,
                mac: crate::cap::make_mac(res.0, rights),
            };
            CAP_TABLES
                .lock()
                .insert(target, root, namespace, CapabilityDomain::PID)
                .unwrap();
            run(pid, namespace, target, source, root);
            reset_test_tables(&[target]);
            crate::namespace::clear_pid(target);
            assert_eq!(
                crate::sched::config::release_generation(target),
                crate::sched::config::GenerationReleaseOutcomeV1::Released
            );
            crate::event::tx::destroy_event(ResId::new(source.res_id).payload(), pid).unwrap();
            CAP_TABLES.lock().remove(pid, source.res_id);
            crate::RES_TABLE.release(res, target).unwrap();
        });
    }

    fn request(
        source: Capability,
        root: Capability,
        operation: u16,
        rights: u32,
    ) -> EventTxProjectionRequestV1 {
        EventTxProjectionRequestV1 {
            version: 1,
            size: 56,
            operation,
            reserved0: 0,
            rights,
            reserved1: 0,
            source,
            target_root: root,
            publication_epoch: if operation == abi::eventtx::PROJECTION_WITHDRAW_V1 {
                CAP_TABLES
                    .lock()
                    .table(ResId::new(root.res_id).payload())
                    .and_then(|table| table.get(source.res_id))
                    .map_or(1, |slot| slot.publication_epoch)
            } else {
                0
            },
        }
    }

    #[test]
    fn publication_rollback_is_hidden_and_commit_installs_only_reduced_rights() {
        fixture(|pid, ns, target, source, root| {
            let req = request(source, root, abi::eventtx::PROJECTION_PUBLISH_V1, 1);
            let before = CAP_TABLES.lock().next_publication_epoch;
            let control = EventTxProjectionCapControlV1::capture(pid, ns, ns, req).unwrap();
            let cap = control.projection();
            let output = control.reserve_publish().unwrap();
            drop(output);
            assert_eq!(CAP_TABLES.lock().next_publication_epoch, before);
            assert!(!CAP_TABLES.lock().contains(target, cap.res_id));
            EventTxProjectionCapControlV1::capture(pid, ns, ns, req)
                .unwrap()
                .reserve_publish()
                .unwrap()
                .commit_infallible();
            assert_eq!(
                CAP_TABLES
                    .lock()
                    .table(target)
                    .unwrap()
                    .get(cap.res_id)
                    .unwrap()
                    .cap,
                cap
            );
            assert_eq!({ cap.rights }, 1);
            assert!(
                EventTxProjectionCapControlV1::capture(pid, ns, ns, req)
                    .unwrap()
                    .reserve_publish()
                    .is_err()
            );
            EventTxProjectionCapControlV1::capture(
                pid,
                ns,
                ns,
                request(source, root, abi::eventtx::PROJECTION_WITHDRAW_V1, 1),
            )
            .unwrap()
            .withdraw_exact()
            .unwrap();
            assert!(!CAP_TABLES.lock().contains(target, cap.res_id));
        });
    }

    #[test]
    fn wrong_owner_mac_rights_scope_and_operation_do_not_publish() {
        fixture(|pid, ns, target, source, root| {
            let req = request(source, root, abi::eventtx::PROJECTION_PUBLISH_V1, 1);
            assert!(EventTxProjectionCapControlV1::capture(target, ns, ns, req).is_none());
            assert!(
                EventTxProjectionCapControlV1::capture(pid, ns, NamespaceId::new(0xE701), req)
                    .is_none()
            );
            for bad in [
                EventTxProjectionRequestV1 { rights: 3, ..req },
                EventTxProjectionRequestV1 {
                    source: Capability {
                        mac: source.mac ^ 1,
                        ..source
                    },
                    ..req
                },
            ] {
                assert!(EventTxProjectionCapControlV1::capture(pid, ns, ns, bad).is_none());
            }
            assert!(
                EventTxProjectionCapControlV1::capture(pid, ns, ns, req)
                    .unwrap()
                    .withdraw_exact()
                    .is_err()
            );
            assert!(!CAP_TABLES.lock().contains(target, source.res_id));
        });
    }

    #[test]
    fn withdrawal_requires_exact_rights_and_preserves_a_different_projection() {
        fixture(|pid, ns, target, source, root| {
            let publish = request(source, root, abi::eventtx::PROJECTION_PUBLISH_V1, 2);
            let control = EventTxProjectionCapControlV1::capture(pid, ns, ns, publish).unwrap();
            let cap = control.projection();
            control.reserve_publish().unwrap().commit_infallible();
            assert!(
                EventTxProjectionCapControlV1::capture(
                    pid,
                    ns,
                    ns,
                    request(source, root, abi::eventtx::PROJECTION_WITHDRAW_V1, 1)
                )
                .unwrap()
                .withdraw_exact()
                .is_err()
            );
            assert_eq!(
                CAP_TABLES
                    .lock()
                    .table(target)
                    .unwrap()
                    .get(cap.res_id)
                    .unwrap()
                    .cap,
                cap
            );
            EventTxProjectionCapControlV1::capture(
                pid,
                ns,
                ns,
                request(source, root, abi::eventtx::PROJECTION_WITHDRAW_V1, 2),
            )
            .unwrap()
            .withdraw_exact()
            .unwrap();
        });
    }

    #[test]
    fn observe_reduced_reader_binds_actual_holder_epoch_and_live_resource() {
        fixture(|pid, ns, target, source, root| {
            let control = EventTxProjectionCapControlV1::capture(
                pid,
                ns,
                ns,
                request(source, root, abi::eventtx::PROJECTION_PUBLISH_V1, 1),
            )
            .unwrap();
            let reader = control.projection();
            let output = control.reserve_publish().unwrap();
            let epoch = output.publication_epoch();
            output.commit_infallible();
            let operand = ExactCapabilityMutationRequestV1::scoped(
                target,
                reader,
                crate::cap::Rights::R.bits(),
                ns,
                CapabilityDomain::PID,
            );
            let captured = ExactCapabilityMutationAuthorityV1::capture(&[operand]).unwrap();
            let request = abi::eventtx::EventTxObserveRequestV1::new(reader);
            crate::event::tx::signal_event(ResId::new(source.res_id).payload()).unwrap();
            let reply = captured.observe_eventtx(target, ns, request).unwrap();
            assert!(reply.canonical_for(&request));
            assert_eq!(reply.publication_epoch, epoch);
            assert_eq!(reply.stats.owner_pid, pid);
            assert_eq!(reply.stats.signals_total, 1);
            assert!(
                crate::RES_TABLE
                    .release(ResId::new(source.res_id), pid)
                    .is_err()
            );
            assert!(
                crate::event::tx::destroy_event(ResId::new(source.res_id).payload(), pid).is_err()
            );
            drop(captured);
            EventTxProjectionCapControlV1::capture(
                pid,
                ns,
                ns,
                super::tests::request(source, root, abi::eventtx::PROJECTION_WITHDRAW_V1, 1),
            )
            .unwrap()
            .withdraw_exact()
            .unwrap();
        });
    }

    #[test]
    fn observe_rejects_unscoped_or_wrong_holder_batches_and_tampered_token() {
        fixture(|pid, ns, target, source, _| {
            let request = abi::eventtx::EventTxObserveRequestV1::new(source);
            let weak = ExactCapabilityMutationAuthorityV1::capture(&[
                ExactCapabilityMutationRequestV1::resident(pid, source, 1),
            ])
            .unwrap();
            assert!(weak.observe_eventtx(pid, ns, request).is_none());
            drop(weak);
            let good = ExactCapabilityMutationAuthorityV1::capture(&[
                ExactCapabilityMutationRequestV1::scoped(pid, source, 1, ns, CapabilityDomain::PID),
            ])
            .unwrap();
            assert!(good.observe_eventtx(target, ns, request).is_none());
            assert!(
                good.observe_eventtx(pid, NamespaceId::new(0xe707), request)
                    .is_none()
            );
            let bad = abi::eventtx::EventTxObserveRequestV1::new(Capability {
                mac: source.mac ^ 1,
                ..source
            });
            assert!(good.observe_eventtx(pid, ns, bad).is_none());
            assert_eq!(
                crate::event::tx::query_stats(ResId::new(source.res_id).payload()).signals_total,
                0
            );
        });
    }

    #[test]
    fn captured_batch_must_cover_the_exact_source_and_target_operands() {
        fixture(|pid, ns, target, source, root| {
            let request = request(source, root, abi::eventtx::PROJECTION_PUBLISH_V1, 1);
            let mut operands =
                EventTxProjectionCapControlV1::operands(pid, ns, ns, request).unwrap();
            operands[0] = ExactCapabilityMutationRequestV1::scoped(
                pid,
                source,
                crate::cap::Rights::R.bits(),
                ns,
                CapabilityDomain::PID,
            );
            let captured = ExactCapabilityMutationAuthorityV1::capture(&operands).unwrap();
            assert!(
                EventTxProjectionCapControlV1::from_captured(captured, pid, ns, ns, request)
                    .is_none()
            );
            assert!(!CAP_TABLES.lock().contains(target, source.res_id));
            let operands = EventTxProjectionCapControlV1::operands(pid, ns, ns, request).unwrap();
            let captured = ExactCapabilityMutationAuthorityV1::capture(&operands[..1]).unwrap();
            assert!(
                EventTxProjectionCapControlV1::from_captured(captured, pid, ns, ns, request)
                    .is_none()
            );
            assert!(!CAP_TABLES.lock().contains(target, source.res_id));
        });
    }

    #[test]
    fn stale_epoch_cannot_remove_a_byte_identical_republication() {
        fixture(|pid, ns, target, source, root| {
            let publish = request(source, root, abi::eventtx::PROJECTION_PUBLISH_V1, 1);
            let output = EventTxProjectionCapControlV1::capture(pid, ns, ns, publish)
                .unwrap()
                .reserve_publish()
                .unwrap();
            let old_epoch = output.publication_epoch();
            output.commit_infallible();
            let withdraw = request(source, root, abi::eventtx::PROJECTION_WITHDRAW_V1, 1);
            EventTxProjectionCapControlV1::capture(pid, ns, ns, withdraw)
                .unwrap()
                .withdraw_exact()
                .unwrap();
            let output = EventTxProjectionCapControlV1::capture(pid, ns, ns, publish)
                .unwrap()
                .reserve_publish()
                .unwrap();
            let new_epoch = output.publication_epoch();
            assert_ne!(old_epoch, new_epoch);
            output.commit_infallible();
            let stale = EventTxProjectionRequestV1 {
                publication_epoch: old_epoch,
                ..withdraw
            };
            assert!(
                EventTxProjectionCapControlV1::capture(pid, ns, ns, stale)
                    .unwrap()
                    .withdraw_exact()
                    .is_err()
            );
            assert_eq!(
                CAP_TABLES
                    .lock()
                    .table(target)
                    .unwrap()
                    .get(source.res_id)
                    .unwrap()
                    .publication_epoch,
                new_epoch
            );
            let current = EventTxProjectionRequestV1 {
                publication_epoch: new_epoch,
                ..withdraw
            };
            EventTxProjectionCapControlV1::capture(pid, ns, ns, current)
                .unwrap()
                .withdraw_exact()
                .unwrap();
        });
    }
}
