//! C1 producer recovery is an exact signed V5 lane. Its public original
//! plan permits only its original success publication; no public plan means
//! failure-only closure, preserving every private byte and partial asset.
use super::{Binding, Cleanup, DEADLINE_MS, publication::Fixed};
use crate::{
    containerization_producer::{self as producer, failure::Unplanned, publication::Publication},
    fsio, hostproc, protected_data as data,
    scheduler::{Active, Custody},
};
use serde_json::{Value, json};
use std::{io, path::Path, sync::atomic::AtomicI32};

const RECORD: &str = "containerization-unplanned-resources.json";

pub(crate) fn eligible(active: &Active) -> bool {
    let seed = &active.value["result_seed"];
    let command = seed["command"].as_array().and_then(|args| {
        args.iter()
            .map(|arg| arg.as_str().map(|arg| arg.as_bytes().to_vec()))
            .collect::<Option<Vec<_>>>()
    });
    active.custody == Custody::Native
        && active.execution_class == "authority-free-local-diagnostic"
        && active.value["capture"]["required"] == false
        && active.value["wrapper_capsule"]["required"] == false
        && seed["development_cycle_parent_observation"]["required"] == false
        && seed["artifact_writer"]["required"] == false
        && seed["feedback_only_broker_observation"]["required"] == false
        && command
            .as_ref()
            .and_then(|args| producer::Kind::detect(args))
            .is_some()
}

/// Only the public plan selects success recovery. An unknown public stage
/// alias is also sent to the strict plan reader, where it fails closed.
pub(crate) fn planned(active: &Active) -> bool {
    let name = producer::publication::PLAN;
    [
        name.to_string(),
        format!(".{name}.stage"),
        format!(".{name}.write"),
    ]
    .iter()
    .any(|name| fsio::lexists(&active.owner_evidence_root.join(name)))
}

pub(crate) fn signed(active: &Active) -> io::Result<producer::Binding> {
    if !eligible(active) {
        return Err(data::invalid("native_containerization_scope_invalid"));
    }
    let binding = Binding::load(active)?;
    binding
        .launch
        .resources
        .containerization_producer
        .clone()
        .ok_or_else(|| data::invalid("native_containerization_signed_producer_missing"))
}

/// A normal failure or an observed failure forwarded by recovery still
/// needs the exact untouched producer resources. No success plan is inferred.
pub(crate) fn unplanned(active: &Active) -> io::Result<Unplanned> {
    let producer = signed(active)?;
    Unplanned::observe(&producer, &active.owner_evidence_root)
}

/// A matching current owner always uses the live reader and never falls
/// back after its failure. A strict absent/successor state may instead prove
/// that this exact known owner retired, using its immutable anchor. Invalid
/// current state is not interpreted as absence or retirement.
pub(crate) fn completed(
    context: &crate::scheduler::ActiveContext<'_>,
    active: &Active,
) -> io::Result<Publication> {
    let producer = signed(active)?;
    let publication = match crate::scheduler::read_active(
        context,
        &context.roots.active,
        crate::scheduler::ActiveKind::Active,
    ) {
        crate::scheduler::ActiveRead::Valid(current) if current.digest == active.digest => {
            Publication::load(&context.roots.active, &current, &producer)?
        }
        crate::scheduler::ActiveRead::Absent | crate::scheduler::ActiveRead::Valid(_) => {
            Publication::load_completed(context, &producer)?
        }
        crate::scheduler::ActiveRead::Invalid => {
            return Err(data::invalid(
                "native_containerization_current_owner_invalid",
            ));
        }
    };
    publication.require_closed()?;
    Ok(publication)
}

pub(crate) fn resume(
    active_path: &Path,
    active: &Active,
    cleanup: &Cleanup,
    interrupt: &AtomicI32,
) -> io::Result<Publication> {
    let deadline = hostproc::monotonic_ms().saturating_add(DEADLINE_MS);
    if !eligible(active) || !planned(active) || cleanup.active_digest != active.digest {
        return Err(data::invalid("native_containerization_plan_scope_invalid"));
    }
    let binding = Binding::load(active)?;
    let producer = binding
        .launch
        .resources
        .containerization_producer
        .as_ref()
        .ok_or_else(|| data::invalid("native_containerization_signed_producer_missing"))?;
    let fence = &mut || {
        binding.fence(active_path, active, interrupt, deadline)?;
        if !cleanup.unchanged() {
            return Err(data::invalid("native_containerization_cleanup_changed"));
        }
        cleanup.require_empty_session()
    };
    fence()?;
    let publication = Publication::load(active_path, active, producer)?;
    fence()?;
    publication.finish(fence)?;
    publication.require_closed()?;
    fence()?;
    Ok(publication)
}

struct Observation {
    owner: data::Directory,
    original: Binding,
    resources: Unplanned,
    value: Value,
}

impl Observation {
    fn load(active: &Active, cleanup: &Cleanup) -> io::Result<Self> {
        if !eligible(active)
            || planned(active)
            || cleanup.active_digest != active.digest
            || !cleanup.unchanged()
        {
            return Err(data::invalid(
                "native_containerization_unplanned_scope_invalid",
            ));
        }
        let owner = data::Directory::private(&active.owner_evidence_root)?;
        let original = Binding::load(active)?;
        let producer = original
            .launch
            .resources
            .containerization_producer
            .as_ref()
            .ok_or_else(|| data::invalid("native_containerization_signed_producer_missing"))?;
        let resources = Unplanned::observe(producer, &owner.path)?;
        let value = json!({"schema":"kagiroi.build_broker.containerization_unplanned_resources.v1",
            "contract":"NativeContainerizationUnplannedResourcesV1","active_digest":active.digest,
            "action_id":active.action,"lease_epoch":active.epoch,"owner_nonce":active.nonce,
            "prebound":{"path":original.prebound.path,"digest":original.prebound.digest},
            "launch":{"path":original.launch.blob.path,"digest":original.launch.blob.digest},
            "cleanup":{"path":cleanup.terminal.path,"digest":cleanup.terminal.digest},
            "resources":resources.reference(),"state":"failure_only_resources_retained",
            "effect_class":"record_native_containerization_failure_resources",
            "authorization_mode":"validated_original_signed_resources_and_stale_owner_cleanup",
            "rollback_posture":"preserve_private_plan_receipt_and_unexposed_workload_assets",
            "role":"diagnostic_fallback","acceptance_eligible":false,"release_proof":false,"direct_merge":false});
        let observation = Self {
            owner,
            original,
            resources,
            value,
        };
        observation.verify()?;
        Ok(observation)
    }

    fn verify(&self) -> io::Result<()> {
        self.resources.verify()?;
        if !self.owner.unchanged() || !self.original.unchanged() {
            return Err(data::invalid(
                "native_containerization_unplanned_inputs_changed",
            ));
        }
        Ok(())
    }
}

pub(crate) struct Closed {
    observation: Observation,
    record: data::Blob,
}
impl Closed {
    pub(crate) fn reference(&self) -> Value {
        json!({"path":self.record.path,"digest":self.record.digest})
    }
    pub(crate) fn unchanged(&self) -> bool {
        self.require_current_closed().is_ok()
    }
    pub(crate) fn components(&self) -> Vec<Vec<u8>> {
        vec![
            self.record.bytes.clone(),
            self.observation.original.prebound.bytes.clone(),
            self.observation.original.launch.blob.bytes.clone(),
        ]
    }
    pub(crate) fn require_current_closed(&self) -> io::Result<()> {
        self.observation.verify()?;
        if !self.record.unchanged() {
            return Err(data::invalid(
                "native_containerization_unplanned_record_changed",
            ));
        }
        Ok(())
    }
}

pub(crate) fn validate(active: &Active, cleanup: &Cleanup) -> io::Result<Closed> {
    let observation = Observation::load(active, cleanup)?;
    let record = data::Blob::read(
        &observation.owner.path.join(RECORD),
        fsio::MAX_RECEIPT_BYTES,
        Some(0o600),
    )?;
    if record.bytes != data::encode(&observation.value) {
        return Err(data::invalid(
            "native_containerization_unplanned_record_mismatch",
        ));
    }
    let closed = Closed {
        observation,
        record,
    };
    closed.require_current_closed()?;
    Ok(closed)
}

pub(crate) fn recover_unplanned(
    active_path: &Path,
    active: &Active,
    cleanup: &Cleanup,
    interrupt: &AtomicI32,
) -> io::Result<Closed> {
    let deadline = hostproc::monotonic_ms().saturating_add(DEADLINE_MS);
    let observation = Observation::load(active, cleanup)?;
    let mut fence = || {
        observation
            .original
            .fence(active_path, active, interrupt, deadline)?;
        observation.verify()?;
        if !cleanup.unchanged() {
            return Err(data::invalid("native_containerization_cleanup_changed"));
        }
        cleanup.require_empty_session()
    };
    fence()?;
    Fixed::new(&observation.owner.path, RECORD)?
        .publish(&data::encode(&observation.value), &mut fence)?;
    fence()?;
    validate(active, cleanup)
}
