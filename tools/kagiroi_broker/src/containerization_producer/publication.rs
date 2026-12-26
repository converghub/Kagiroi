//! The producer's original decision is durable before result.json. Recovery
//! can finish this exact plan; it cannot create a success from missing or
//! unknown plan bytes. Existing producer receipt schemas remain unchanged.
use super::{
    Binding, Kind, SWIFT_BINARY,
    asset::Asset,
    namespace::{Check, Transition},
    owner::Pending,
    plan_auth, seal, workload,
};
use crate::{fsio, protected_data as data, reserved_publication, scheduler::Active};
use base64::{Engine, engine::general_purpose::STANDARD};
use serde_json::{Value, json};
use std::{
    io,
    path::{Path, PathBuf},
};

pub(crate) const PLAN: &str = "containerization-producer-plan.json";
const CONTRACT: &str = "NativeContainerizationProducerPlanV1";

enum Assets {
    Swift(Asset),
    Workload(workload::Inputs),
}
impl Assets {
    fn open(binding: &Binding) -> io::Result<Self> {
        if binding.kind == Kind::SwiftRunner {
            Asset::open(
                &binding.workspace,
                &binding.workspace.join(SWIFT_BINARY),
                512 << 20,
                None,
                true,
                false,
            )
            .map(|(asset, _)| Self::Swift(asset))
        } else {
            workload::Inputs::open(binding).map(Self::Workload)
        }
    }
    fn verify(&self) -> io::Result<()> {
        match self {
            Self::Swift(asset) => asset.verify(),
            Self::Workload(inputs) => inputs.verify(),
        }
    }
    fn accept_transition(
        &self,
        transition: Transition,
        observe: &mut impl FnMut() -> io::Result<()>,
    ) -> io::Result<()> {
        transition.require_current(observe)?;
        // Validate all original files/parents before changing any local
        // observation. The primitive witness has already been consumed and
        // bound to the original signed plan, owner, kind and receipt.
        match self {
            Self::Swift(asset) => {
                if !asset.covers_transition(&transition) {
                    return Err(data::invalid(
                        "containerization_swift_transition_scope_invalid",
                    ));
                }
                asset.check_transition(&transition)?;
            }
            Self::Workload(inputs) => inputs.check_transition(&transition)?,
        }
        transition.require_current(observe)?;
        match self {
            Self::Swift(asset) => asset.retain_transition(&transition),
            Self::Workload(inputs) => inputs.retain_transition(&transition),
        }
        self.verify()
    }
    fn reference(&self) -> Value {
        match self {
            Self::Swift(asset) => asset.reference(),
            Self::Workload(inputs) => inputs.reference(),
        }
    }
}

fn content(path: &Path, bytes: &[u8]) -> Value {
    json!({"path":path,"digest":fsio::sha256_label(bytes),"payload_b64":STANDARD.encode(bytes)})
}
fn decode(value: &Value, path: &Path) -> io::Result<Vec<u8>> {
    let bytes = STANDARD
        .decode(value["payload_b64"].as_str().unwrap_or(""))
        .map_err(|_| data::invalid("containerization_producer_plan_payload_invalid"))?;
    if bytes.len() > fsio::MAX_RECEIPT_BYTES || content(path, &bytes) != *value {
        return Err(data::invalid(
            "containerization_producer_plan_payload_invalid",
        ));
    }
    data::unique_json(&bytes)?;
    Ok(bytes)
}

fn receipt(binding: &Binding, pending: &Pending, assets: &Assets) -> io::Result<Vec<u8>> {
    let owner = binding.reservation.directory.path.parent().unwrap();
    let terminal = &pending.records["terminal"];
    let result = &pending.records["result"];
    let terminal_path = owner.join("terminal.json");
    let terminal_relative = terminal_path
        .strip_prefix(&binding.workspace)
        .map_err(|_| data::invalid("containerization_producer_terminal_scope_invalid"))?;
    let episode = fsio::sha256_label(
        format!(
            "{}\0{}\0{}\0",
            binding.action_id, binding.lease_epoch, binding.owner_nonce
        )
        .as_bytes(),
    );
    let child = pending.result["child_receipt"]["digest"]
        .as_str()
        .filter(|v| data::hex64(v))
        .ok_or_else(|| data::invalid("containerization_producer_child_digest_invalid"))?;
    let value = match assets {
        Assets::Swift(binary) => json!({
            "schema":"kagiroi.build_flight_broker.containerization_lifecycle_runner_producer.v1",
            "contract":"BuildFlightBrokerV1.ContainerizationLifecycleRunnerProducerV1",
            "role":"diagnostic_build_provenance","source_generation":format!("sha256:{}",binding.source_generation),
            "binary_path":SWIFT_BINARY,"binary_sha256":binary.digest(),"binary_size":binary.size(),
            "build_action_id":binding.action_id,"owner_episode_digest":episode,"child_receipt_digest":format!("sha256:{child}"),
            "broker_result_path":owner.join("result.json").strip_prefix(&binding.workspace).map_err(|_|data::invalid("containerization_producer_result_scope_invalid"))?,
            "broker_result_digest":fsio::sha256_label(result),"broker_terminal_path":terminal_relative,
            "broker_terminal_digest":fsio::sha256_label(terminal),"complete":true,"acceptance_eligible":false,"release_proof":false
        }),
        Assets::Workload(inputs) => {
            json!({"schema":"kagiroi.boundary_policy.workload_producer.v1","role":"diagnostic_build_provenance","complete":true,
                "source_generation":format!("sha256:{}",binding.source_generation),"action_id":format!("sha256:{}",binding.action_id),
                "owner_episode_digest":episode,"child_receipt_digest":format!("sha256:{child}"),"manifest_sha256":inputs.manifest_digest(),
                "terminal_path":terminal_relative,"terminal_sha256":fsio::sha256_label(terminal),
                "acceptance_eligible":false,"release_proof":false,"direct_merge":false})
        }
    };
    let bytes = data::encode(&value);
    if bytes.len() > 64 << 10 {
        return Err(data::invalid(
            "containerization_producer_receipt_size_limit",
        ));
    }
    Ok(bytes)
}

pub(crate) struct Publication {
    binding: Binding,
    owner: data::Directory,
    pending: Pending,
    assets: Assets,
    plan_path: PathBuf,
    plan: Vec<u8>,
    receipt: Vec<u8>,
}

impl Publication {
    fn assemble(
        active_path: &Path,
        active: &Active,
        binding: &Binding,
        result: &[u8],
    ) -> io::Result<Self> {
        binding.validate_active(active)?;
        let owner = data::Directory::private(&active.owner_evidence_root)?;
        let pending = Pending::new(active_path, active, binding, result)?;
        Self::from_pending(binding, owner, pending)
    }

    fn from_pending(
        binding: &Binding,
        owner: data::Directory,
        pending: Pending,
    ) -> io::Result<Self> {
        let assets = Assets::open(binding)?;
        let receipt = receipt(binding, &pending, &assets)?;
        let records = pending
            .records
            .iter()
            .map(|(name, bytes)| {
                (
                    name.clone(),
                    content(&owner.path.join(format!("{name}.json")), bytes),
                )
            })
            .collect::<serde_json::Map<String, Value>>();
        let value = json!({"schema":"kagiroi.build_broker.containerization_producer_plan.v1","contract":CONTRACT,
            "binding":binding,"original_owner":pending.input_references(),"assets":assets.reference(),"records":records,
            "producer_receipt":content(&binding.destination,&receipt),"producer_mode":binding.kind.mode(),"signature_algorithm":crate::record_signature::Key::parse(&binding.plan_verification_key)?.algorithm(),
            "effect_class":"publish_native_containerization_build_provenance","authorization_mode":"original_success_and_signed_producer_reservations",
            "rollback_posture":"forward_only_after_durable_plan_retain_preimage_preserve_unknown_slots","role":"diagnostic_fallback",
            "acceptance_eligible":false,"release_proof":false,"direct_merge":false});
        let plan = data::encode(&value);
        if plan.len() > fsio::MAX_RECEIPT_BYTES {
            return Err(data::invalid("containerization_producer_plan_size_limit"));
        }
        let publication = Self {
            binding: binding.clone(),
            plan_path: owner.path.join(PLAN),
            owner,
            pending,
            assets,
            plan,
            receipt,
        };
        publication.inputs_unchanged()?;
        Ok(publication)
    }

    /// Completed history has its own explicit retirement-anchor reader. It
    /// does not inspect a successor's Active or relax the live-owner path.
    pub(crate) fn load_completed(
        context: &crate::scheduler::ActiveContext<'_>,
        binding: &Binding,
    ) -> io::Result<Self> {
        let owner = data::Directory::private(
            binding
                .reservation
                .directory
                .path
                .parent()
                .ok_or_else(|| data::invalid("containerization_producer_owner_missing"))?,
        )?;
        binding.validate(&owner.path)?;
        let path = owner.path.join(PLAN);
        binding.publication_plan.identity_at(&path, &[1])?;
        let bytes = fsio::stable_read(&path, fsio::MAX_RECEIPT_BYTES, &[1], Some(0o600))?;
        let value = data::unique_json(&bytes)?;
        plan_auth::verify(&binding.plan_verification_key, &value)?;
        if value["original_owner"]["active"]["path"] != json!(context.roots.active) {
            return Err(data::invalid(
                "containerization_producer_historical_state_root_mismatch",
            ));
        }
        let digest = value["original_owner"]["active"]["digest"]
            .as_str()
            .and_then(|v| v.strip_prefix("sha256:"))
            .filter(|v| data::hex64(v))
            .ok_or_else(|| {
                data::invalid("containerization_producer_historical_active_digest_invalid")
            })?;
        let anchor = context
            .roots
            .active_retirements
            .join(&binding.action_id)
            .join(format!(
                "{}.{}.{digest}.json",
                binding.lease_epoch, binding.owner_nonce
            ));
        let result = decode(&value["records"]["result"], &owner.path.join("result.json"))?;
        let pending = Pending::historical(context, &anchor, binding, &result)?;
        let mut publication = Self::from_pending(binding, owner, pending)?;
        publication.accept_signed_plan(bytes, &value)?;
        publication.require_closed()?;
        Ok(publication)
    }

    pub(crate) fn prepare(
        active_path: &Path,
        active: &Active,
        binding: &Binding,
        result: &[u8],
        signer: &mut plan_auth::Signer,
        fence: &mut impl FnMut() -> io::Result<()>,
    ) -> io::Result<Self> {
        fence()?;
        binding.verify_empty(&active.owner_evidence_root)?;
        let mut value = Self::assemble(active_path, active, binding, result)?;
        // A normal owner prepares this before any result/publication/terminal.
        value
            .pending
            .publications
            .verify_empty(&value.owner.path, None)?;
        if fsio::lexists(&value.plan_path) {
            return Err(data::invalid(
                "containerization_producer_plan_already_exists",
            ));
        }
        fence()?;
        value.inputs_unchanged()?;
        value.plan = signer.seal(
            &binding.plan_verification_key,
            &data::unique_json(&value.plan)?,
        )?;
        if value.plan.len() > fsio::MAX_RECEIPT_BYTES {
            return Err(data::invalid("containerization_producer_plan_size_limit"));
        }
        // Owner-root writes do not change any asset parent. All original
        // parent versions remain exact through these unrelated effects.
        seal::publish(
            &binding.publication_plan,
            &value.plan_path,
            &value.plan,
            0o600,
            &mut || {
                fence()?;
                value.inputs_unchanged()?;
                fence()
            },
        )?;
        value.verify_plan()?;
        Ok(value)
    }

    pub(crate) fn load(active_path: &Path, active: &Active, binding: &Binding) -> io::Result<Self> {
        binding.validate_active(active)?;
        let path = active.owner_evidence_root.join(PLAN);
        binding.publication_plan.identity_at(&path, &[1, 2])?;
        let bytes = fsio::stable_read(&path, fsio::MAX_RECEIPT_BYTES, &[1, 2], Some(0o600))?;
        let value = data::unique_json(&bytes)?;
        plan_auth::verify(&binding.plan_verification_key, &value)?;
        let result = decode(&value["records"]["result"], &active.result_path)?;
        let mut publication = Self::assemble(active_path, active, binding, &result)?;
        publication.accept_signed_plan(bytes, &value)?;
        publication.verify_plan()?;
        Ok(publication)
    }

    /// The actual original signature is retained. Reconstructing the same
    /// unsigned projection checks its facts; it never creates a new decision.
    fn accept_signed_plan(&mut self, bytes: Vec<u8>, signed: &Value) -> io::Result<()> {
        plan_auth::verify(&self.binding.plan_verification_key, signed)?;
        let mut expected = data::unique_json(&self.plan)?;
        expected["signature"] = signed["signature"].clone();
        if data::encode(&expected) != bytes {
            return Err(data::invalid(
                "containerization_producer_plan_decision_mismatch",
            ));
        }
        self.plan = bytes;
        Ok(())
    }

    fn inputs_unchanged(&self) -> io::Result<()> {
        self.non_asset_inputs_unchanged()?;
        self.assets.verify()
    }
    fn non_asset_inputs_unchanged(&self) -> io::Result<()> {
        if !self.owner.unchanged() {
            return Err(data::invalid("containerization_producer_owner_changed"));
        }
        self.pending.verify()
    }
    fn verify_plan(&self) -> io::Result<()> {
        self.inputs_unchanged()?;
        seal::verify_published(
            &self.binding.publication_plan,
            &self.plan_path,
            &self.plan,
            0o600,
        )
    }
    pub(crate) fn reference(&self) -> Value {
        json!({"path":self.plan_path,"digest":fsio::sha256_label(&self.plan)})
    }

    pub(super) fn receipt_value(&self) -> io::Result<Value> {
        data::unique_json(&self.receipt)
    }

    pub(crate) fn components(&self) -> Vec<Vec<u8>> {
        let mut values = vec![self.plan.clone(), self.receipt.clone()];
        values.extend(self.pending.records.values().cloned());
        values
    }

    pub(crate) fn finish(&self, fence: &mut impl FnMut() -> io::Result<()>) -> io::Result<()> {
        self.verify_plan()?;
        seal::publish(
            &self.binding.publication_plan,
            &self.plan_path,
            &self.plan,
            0o600,
            &mut || self.effect_fence(fence),
        )?;
        for name in [
            "result",
            "publication",
            "native-same-posix-session-diagnostic",
            "terminal",
        ] {
            let paths = reserved_publication::owner_slots(&self.owner.path, name)?;
            let slot = reserved_publication::Reserved::open(
                &self.pending.publications.files[name],
                &paths,
                reserved_publication::OWNER_MASKS,
            )?;
            slot.publish_owner(
                &self.owner.path,
                name,
                &self.pending.records[name],
                &mut || self.effect_fence(fence),
            )?;
        }
        self.effect_fence(fence)?;
        if let Some(previous) = &self.binding.previous {
            previous.preserve_receipt(&self.binding, &self.plan, &self.receipt, &mut |check| {
                match check {
                    Check::Observe => fence(),
                    Check::Full => self.effect_fence(fence),
                    Check::Changed(witness) => {
                        self.transition_fence(fence)?;
                        let transition =
                            witness.consume(&self.binding, &self.plan, &self.receipt, fence)?;
                        self.assets.accept_transition(transition, fence)?;
                        self.effect_fence(fence)
                    }
                }
            })?;
        }
        seal::publish_receipt(
            &self.binding,
            &self.plan,
            &self.receipt,
            &mut |check| match check {
                // This is the original caller's small fence, not a recursive
                // asset/roster check. Recovery preserves its absolute deadline,
                // interrupt and cleanup checks at every scan step. Normal owner
                // retains its existing interrupt/Active fence, with no new timer.
                Check::Observe => fence(),
                Check::Full => self.effect_fence(fence),
                Check::Changed(witness) => {
                    self.transition_fence(fence)?;
                    let transition =
                        witness.consume(&self.binding, &self.plan, &self.receipt, fence)?;
                    self.assets.accept_transition(transition, fence)?;
                    self.effect_fence(fence)
                }
            },
        )?;
        self.require_closed()?;
        self.effect_fence(fence)
    }

    fn effect_fence(&self, fence: &mut impl FnMut() -> io::Result<()>) -> io::Result<()> {
        fence()?;
        self.verify_plan()?;
        // In particular a fresh full-byte check cannot cross the original
        // deadline and still authorize the next effect.
        fence()
    }

    fn transition_fence(&self, fence: &mut impl FnMut() -> io::Result<()>) -> io::Result<()> {
        fence()?;
        self.non_asset_inputs_unchanged()?;
        seal::verify_published(
            &self.binding.publication_plan,
            &self.plan_path,
            &self.plan,
            0o600,
        )?;
        fence()
    }

    pub(crate) fn require_closed(&self) -> io::Result<()> {
        self.verify_plan()?;
        seal::verify_closed(
            &self.binding.publication_plan,
            &self.plan_path,
            &self.plan,
            0o600,
        )?;
        for name in [
            "result",
            "publication",
            "native-same-posix-session-diagnostic",
            "terminal",
        ] {
            let path = self.owner.path.join(format!("{name}.json"));
            let actual = fsio::stable_read(&path, fsio::MAX_RECEIPT_BYTES, &[1], Some(0o600))?;
            if actual != self.pending.records[name] {
                return Err(data::invalid(
                    "containerization_producer_owner_record_changed",
                ));
            }
            self.pending.publications.files[name].identity_at(&path, &[1])?;
        }
        seal::verify_closed(
            &self.binding.reservation,
            &self.binding.destination,
            &self.receipt,
            self.binding.kind.mode(),
        )?;
        if let Some(previous) = &self.binding.previous {
            // Completed re-entry checks both the preserved old inode and the
            // signed current one. There are no effects in this closed state.
            previous.verify_archived(&self.binding.reservation, &self.receipt)?;
        }
        self.verify_plan()
    }
}
