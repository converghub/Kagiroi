//! Host-owned selection for one disposable A/B experiment. Neither the subject
//! disk nor its guest has access to any approval key or the selector state.
mod cli;
mod journal;
#[cfg(test)]
mod tests;

pub(crate) use cli::{Action, run};
use journal::Journal;

use super::persist_reboot::protected_data::{self, ProtectedData};
use anyhow::{Context, Result, ensure};
use ed25519_dalek::{Signature, VerifyingKey};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt};
use std::{
    collections::BTreeSet,
    fs,
    io::{Read, Write},
    path::Path,
};

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(super) struct Image {
    pub(super) raw: String,
    pub(super) elf: String,
    pub(super) epoch: u64,
    pub(super) data_schema: u64,
}

fn digest(s: &str) -> bool {
    s.len() == 64
        && s.bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}
impl Image {
    fn valid(&self) -> bool {
        digest(&self.raw) && digest(&self.elf) && self.data_schema > 0
    }
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(super) struct Policy {
    /// Raw public keys belonging to three distinct host authorities.
    pub(super) trial_key: String,
    pub(super) promotion_key: String,
    pub(super) security_key: String,
    pub(super) floor: u64,
    pub(super) revoked: BTreeSet<String>,
}
impl Policy {
    fn uses_ml_dsa(&self) -> bool {
        [&self.security_key, &self.trial_key, &self.promotion_key]
            .into_iter()
            .all(|key| {
                key.len() == 2 * kagiroi_pqc::PUBLIC_KEY_BYTES
                    && key
                        .bytes()
                        .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
            })
    }

    fn valid(&self) -> bool {
        self.trial_key != self.security_key
            && self.promotion_key != self.security_key
            && self.trial_key != self.promotion_key
            && (self.uses_ml_dsa()
                || (digest(&self.security_key)
                    && digest(&self.trial_key)
                    && digest(&self.promotion_key)))
            && self.revoked.iter().all(|v| digest(v))
    }
    fn allows(&self, image: &Image) -> bool {
        image.epoch >= self.floor && !self.revoked.contains(&image.raw)
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub(super) enum Slot {
    A,
    B,
}
impl Slot {
    fn other(self) -> Self {
        match self {
            Self::A => Self::B,
            Self::B => Self::A,
        }
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq, clap::ValueEnum)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Effect {
    Trial,
    Promote,
}

#[derive(Clone, Copy, Default, Debug, Deserialize, Serialize, PartialEq, Eq, clap::ValueEnum)]
#[serde(rename_all = "snake_case")]
pub(crate) enum TrialCase {
    #[default]
    Readback,
    BeforeFlush,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(super) struct Binding {
    pub(super) scope: String,
    pub(super) deployment: u64,
    pub(super) security_revision: u64,
    #[serde(default)]
    pub(super) trial_case: TrialCase,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) data_sha256: Option<String>,
    pub(super) parent_raw: String,
    pub(super) candidate: Image,
    pub(super) task: String,
    pub(super) capture: String,
    pub(super) nonce: String,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Permit {
    pub(super) effect: Effect,
    pub(super) binding: Binding,
    pub(super) health: Option<String>,
    pub(super) signature: String,
}

impl Permit {
    fn message(&self) -> Result<Vec<u8>> {
        Ok(serde_json::to_vec(&(
            "kagiroi.local.boot-permit.v1",
            self.effect,
            &self.binding,
            &self.health,
        ))?)
    }
    fn verify(
        &self,
        policy: &Policy,
        effect: Effect,
        binding: &Binding,
        health: Option<&str>,
    ) -> Result<()> {
        ensure!(
            self.effect == effect && &self.binding == binding && self.health.as_deref() == health,
            "BOOT_PERMIT_BINDING"
        );
        let key = match effect {
            Effect::Trial => &policy.trial_key,
            Effect::Promote => &policy.promotion_key,
        };
        verify_role_signature(key, &self.message()?, &self.signature)
            .context("BOOT_PERMIT_SIGNATURE")
    }
}

// The trusted policy fixes the algorithm. Short keys are retained for journal replay
// and the one-time approval that migrates an existing ledger.
fn verify_role_signature(key: &str, message: &[u8], signature: &str) -> Result<()> {
    let signature_bytes = match key.len() {
        64 => 64,
        n if n == 2 * kagiroi_pqc::PUBLIC_KEY_BYTES => kagiroi_pqc::SIGNATURE_BYTES,
        _ => anyhow::bail!("BOOT_PERMIT_KEY"),
    };
    ensure!(
        signature.len() == 2 * signature_bytes,
        "BOOT_PERMIT_SIGNATURE"
    );
    let key = hex::decode(key)?;
    let signature = hex::decode(signature)?;
    if let Ok(legacy) = <&[u8; 32]>::try_from(key.as_slice()) {
        VerifyingKey::from_bytes(legacy)?
            .verify_strict(message, &Signature::from_slice(&signature)?)?;
    } else {
        kagiroi_pqc::verify(&key, message, &signature)
            .map_err(|_| anyhow::anyhow!("BOOT_ML_DSA_SIGNATURE"))?;
    }
    Ok(())
}

/// Reverting selects an already trusted image. It never grants a new trial,
/// changes the security floor or restores an earlier ledger snapshot.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
struct RollbackPermit {
    scope: String,
    previous: String,
    deployment: u64,
    security_revision: u64,
    from: Image,
    to: Image,
    data_sha256: String,
    signature: String,
}
impl RollbackPermit {
    fn message(&self) -> Result<Vec<u8>> {
        Ok(serde_json::to_vec(&(
            "kagiroi.local.boot-rollback.v1",
            &self.scope,
            &self.previous,
            self.deployment,
            self.security_revision,
            &self.from,
            &self.to,
            &self.data_sha256,
        ))?)
    }
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case", tag = "phase")]
enum Phase {
    Stable,
    Staged { binding: Binding },
    Running { binding: Binding },
    Verified { binding: Binding, health: String },
    Quarantined { binding: Binding },
    Rescue,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub(super) struct State {
    scope: String,
    security_revision: u64,
    pub(super) deployment: u64,
    pub(super) slot: Slot,
    pub(super) active: Image,
    last_good: Image,
    rescue: Image,
    policy: Policy,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    data: Option<ProtectedData>,
    phase: Phase,
    used: BTreeSet<String>,
}

impl State {
    pub(super) fn new(
        scope: String,
        current: Image,
        rescue: Image,
        policy: Policy,
    ) -> Result<Self> {
        ensure!(
            digest(&scope)
                && current.valid()
                && rescue.valid()
                && current.raw != rescue.raw
                && policy.valid()
                && policy.allows(&current)
                && policy.allows(&rescue)
                && current.data_schema == rescue.data_schema,
            "BOOT_SELECTOR_BASELINE"
        );
        Ok(Self {
            scope,
            deployment: 1,
            security_revision: 1,
            slot: Slot::A,
            active: current.clone(),
            last_good: current,
            rescue,
            policy,
            phase: Phase::Stable,
            data: None,
            used: BTreeSet::new(),
        })
    }

    fn enroll(&mut self, data: ProtectedData) -> Result<()> {
        ensure!(
            matches!(self.phase, Phase::Stable) && self.data.is_none() && data.valid(),
            "BOOT_DATA_ENROLLMENT"
        );
        self.data = Some(data);
        Ok(())
    }
    pub(super) fn stage(&mut self, binding: Binding) -> Result<()> {
        ensure!(
            matches!(self.phase, Phase::Stable)
                && self.policy.allows(&self.active)
                && self.data.as_ref().is_some_and(
                    |data| binding.data_sha256.as_deref() == Some(data.disk_sha256.as_str())
                )
                && binding.scope == self.scope
                && binding.deployment == self.deployment
                && binding.security_revision == self.security_revision
                && binding.parent_raw == self.active.raw
                && binding.candidate.valid()
                && binding.task.strip_prefix("task-").is_some_and(digest)
                && digest(&binding.capture)
                && digest(&binding.nonce)
                && !self.used.contains(&binding.nonce)
                && self.policy.allows(&binding.candidate)
                && binding.candidate.data_schema == self.active.data_schema,
            "BOOT_SELECTOR_STAGE"
        );
        self.phase = Phase::Staged { binding };
        Ok(())
    }

    pub(super) fn arm(&mut self, permit: &Permit) -> Result<Binding> {
        let Phase::Staged { binding } = &self.phase else {
            anyhow::bail!("BOOT_SELECTOR_NOT_STAGED")
        };
        permit.verify(&self.policy, Effect::Trial, binding, None)?;
        ensure!(
            self.policy.allows(&binding.candidate) && self.used.insert(binding.nonce.clone()),
            "BOOT_SELECTOR_TRIAL_SPENT"
        );
        let binding = binding.clone();
        self.phase = Phase::Running {
            binding: binding.clone(),
        };
        Ok(binding)
    }

    /// Called only by the supervisor with its VMM/worker/device cleanup and
    /// independent health receipt. A process exit alone never sets fenced.
    pub(super) fn finish(&mut self, fenced: bool, health: Option<String>) -> Result<()> {
        let (Phase::Running { binding } | Phase::Quarantined { binding }) = &self.phase else {
            anyhow::bail!("BOOT_SELECTOR_NO_TRIAL")
        };
        let binding = binding.clone();
        if !fenced {
            self.phase = Phase::Quarantined { binding };
            return Ok(());
        }
        if let Some(hash) = health {
            ensure!(
                binding.trial_case == TrialCase::Readback
                    && binding.security_revision == self.security_revision
                    && digest(&hash)
                    && self.policy.allows(&binding.candidate),
                "BOOT_SELECTOR_HEALTH"
            );
            self.phase = Phase::Verified {
                binding,
                health: hash,
            };
        } else {
            self.recover()?;
        }
        Ok(())
    }

    fn recover(&mut self) -> Result<()> {
        if self.policy.allows(&self.active) {
            self.phase = Phase::Stable;
        } else if self.policy.allows(&self.last_good) {
            self.deployment = self
                .deployment
                .checked_add(1)
                .context("BOOT_SELECTOR_GENERATION_EXHAUSTED")?;
            self.active = self.last_good.clone();
            self.slot = self.slot.other();
            self.phase = Phase::Stable;
        } else {
            self.phase = Phase::Rescue;
        }
        Ok(())
    }

    pub(super) fn promote(&mut self, permit: &Permit) -> Result<()> {
        let Phase::Verified { binding, health } = &self.phase else {
            anyhow::bail!("BOOT_SELECTOR_NOT_VERIFIED")
        };
        permit.verify(&self.policy, Effect::Promote, binding, Some(health))?;
        ensure!(
            self.policy.allows(&binding.candidate)
                && binding.deployment == self.deployment
                && binding.security_revision == self.security_revision
                && binding.parent_raw == self.active.raw,
            "BOOT_SELECTOR_PROMOTION_STALE"
        );
        let next = self
            .deployment
            .checked_add(1)
            .context("BOOT_SELECTOR_GENERATION_EXHAUSTED")?;
        self.last_good = self.active.clone();
        self.active = binding.candidate.clone();
        self.slot = self.slot.other();
        self.deployment = next;
        self.phase = Phase::Stable;
        Ok(())
    }

    fn cancel(&mut self, expected: &str, head: &str) -> Result<()> {
        ensure!(expected == head, "BOOT_SELECTOR_STALE_HEAD");
        let (Phase::Staged { binding } | Phase::Verified { binding, .. }) = &self.phase else {
            anyhow::bail!("BOOT_SELECTOR_NOT_CANCELABLE")
        };
        // An exported trial approval must stay spent even if staging is retried.
        self.used.insert(binding.nonce.clone());
        self.phase = Phase::Stable;
        Ok(())
    }

    fn rollback_request(&self, head: &str) -> Result<RollbackPermit> {
        ensure!(
            matches!(self.phase, Phase::Stable)
                && self.last_good.raw != self.active.raw
                && self.policy.allows(&self.last_good)
                && self.last_good.data_schema == self.active.data_schema
                && self.deployment < u64::MAX,
            "BOOT_SELECTOR_NO_ROLLBACK"
        );
        let data = self.data.as_ref().context("BOOT_DATA_NOT_ENROLLED")?;
        Ok(RollbackPermit {
            scope: self.scope.clone(),
            previous: head.to_owned(),
            deployment: self.deployment,
            security_revision: self.security_revision,
            from: self.active.clone(),
            to: self.last_good.clone(),
            data_sha256: data.disk_sha256.clone(),
            signature: String::new(),
        })
    }

    fn rollback(&mut self, permit: &RollbackPermit, head: &str) -> Result<()> {
        let expected = self.rollback_request(head)?.message()?;
        ensure!(permit.message()? == expected, "BOOT_ROLLBACK_BINDING");
        verify_role_signature(&self.policy.promotion_key, &expected, &permit.signature)
            .context("BOOT_PERMIT_SIGNATURE")?;
        self.deployment = self
            .deployment
            .checked_add(1)
            .context("BOOT_SELECTOR_GENERATION_EXHAUSTED")?;
        self.slot = self.slot.other();
        // Leave last_good pointing at the restored image. Reinstalling the
        // rejected release needs a fresh trial and promotion.
        self.active = self.last_good.clone();
        Ok(())
    }

    fn update_security(&mut self, update: &SecurityChange, head: &str) -> Result<()> {
        ensure!(
            update.scope == self.scope
                && update.previous == head
                && update.floor >= self.policy.floor
                && update.revoked.is_superset(&self.policy.revoked)
                && update.revoked.iter().all(|d| digest(d)),
            "BOOT_SECURITY_STALE"
        );
        verify_role_signature(
            &self.policy.security_key,
            &update.message()?,
            &update.signature,
        )
        .context("BOOT_SECURITY_SIGNATURE")?;
        self.security_revision = self
            .security_revision
            .checked_add(1)
            .context("BOOT_SECURITY_SEQUENCE")?;
        self.policy.floor = update.floor;
        self.policy.revoked = update.revoked.clone();
        if let Phase::Running { binding } | Phase::Quarantined { binding } = &self.phase {
            self.phase = Phase::Quarantined {
                binding: binding.clone(),
            };
        } else {
            self.recover()?;
        }
        Ok(())
    }
    fn unsigned_request(&self, effect: Effect) -> Result<Permit> {
        let (binding, health) = match (&self.phase, effect) {
            (Phase::Staged { binding }, Effect::Trial) => (binding, None),
            (Phase::Verified { binding, health }, Effect::Promote) => {
                (binding, Some(health.clone()))
            }
            _ => anyhow::bail!("BOOT_SELECTOR_EFFECT_NOT_READY"),
        };
        ensure!(
            self.policy.allows(&binding.candidate)
                && binding.security_revision == self.security_revision,
            "BOOT_SELECTOR_POLICY_CHANGED"
        );
        Ok(Permit {
            effect,
            binding: binding.clone(),
            health,
            signature: String::new(),
        })
    }

    pub(super) fn pending(&self) -> Option<&Binding> {
        match &self.phase {
            Phase::Staged { binding }
            | Phase::Running { binding }
            | Phase::Verified { binding, .. }
            | Phase::Quarantined { binding } => Some(binding),
            Phase::Stable | Phase::Rescue => None,
        }
    }
    pub(super) fn scope(&self) -> &str {
        &self.scope
    }
    pub(super) fn normal_boot(&self) -> Option<&Image> {
        match self.phase {
            Phase::Stable | Phase::Staged { .. } | Phase::Verified { .. }
                if self.policy.allows(&self.active) =>
            {
                Some(&self.active)
            }
            Phase::Rescue if self.policy.allows(&self.rescue) => Some(&self.rescue),
            _ => None,
        }
    }
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(
    rename_all = "snake_case",
    tag = "event",
    content = "payload",
    deny_unknown_fields
)]
enum Transition {
    Initialize(State),
    Enroll(ProtectedData),
    Stage(Binding),
    Trial(Permit),
    Finish {
        fenced: bool,
        health: Option<String>,
    },
    Promote(Permit),
    Cancel {
        expected_head: String,
    },
    Rollback(RollbackPermit),
    Security(SecurityChange),
    RotateKeys(KeyRotation),
}

impl Transition {
    fn apply(&self, previous: Option<&State>, head: &str) -> Result<State> {
        if let Self::Initialize(state) = self {
            ensure!(previous.is_none(), "BOOT_SELECTOR_ALREADY_INITIALIZED");
            let expected = State::new(
                state.scope.clone(),
                state.active.clone(),
                state.rescue.clone(),
                state.policy.clone(),
            )?;
            ensure!(&expected == state, "BOOT_SELECTOR_INITIAL_STATE");
            return Ok(expected);
        }
        let mut state = previous.context("BOOT_SELECTOR_NOT_INITIALIZED")?.clone();
        match self {
            Self::Stage(binding) => state.stage(binding.clone())?,
            Self::Enroll(data) => state.enroll(data.clone())?,
            Self::Trial(permit) => {
                state.arm(permit)?;
            }
            Self::Finish { fenced, health } => state.finish(*fenced, health.clone())?,
            Self::Promote(permit) => state.promote(permit)?,
            Self::Cancel { expected_head } => state.cancel(expected_head, head)?,
            Self::Rollback(permit) => state.rollback(permit, head)?,
            Self::Security(change) => state.update_security(change, head)?,
            Self::RotateKeys(change) => change.apply(&mut state, head)?,
            Self::Initialize(_) => unreachable!(),
        }
        Ok(state)
    }
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct SecurityChange {
    scope: String,
    previous: String,
    floor: u64,
    revoked: BTreeSet<String>,
    signature: String,
}
impl SecurityChange {
    fn message(&self) -> Result<Vec<u8>> {
        Ok(serde_json::to_vec(&(
            "kagiroi.boot-policy.v1",
            &self.scope,
            &self.previous,
            self.floor,
            &self.revoked,
        ))?)
    }
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct KeyRotation {
    scope: String,
    previous: String,
    trial_key: String,
    promotion_key: String,
    security_key: String,
    current_signature: String,
    new_signature: String,
}

impl KeyRotation {
    fn message(&self) -> Result<Vec<u8>> {
        Ok(serde_json::to_vec(&(
            "kagiroi.boot-key-rotation.ml-dsa-87.v1",
            &self.scope,
            &self.previous,
            &self.trial_key,
            &self.promotion_key,
            &self.security_key,
        ))?)
    }

    fn validated_policy(&self, state: &State, head: &str) -> Result<Policy> {
        ensure!(
            self.scope == state.scope && self.previous == head,
            "BOOT_KEY_ROTATION_STALE"
        );
        ensure!(
            !matches!(
                state.phase,
                Phase::Running { .. } | Phase::Quarantined { .. }
            ),
            "BOOT_KEY_ROTATION_NEEDS_FENCE"
        );
        let next = Policy {
            trial_key: self.trial_key.clone(),
            promotion_key: self.promotion_key.clone(),
            security_key: self.security_key.clone(),
            ..state.policy.clone()
        };
        ensure!(
            next.valid() && next.uses_ml_dsa(),
            "BOOT_KEY_ROTATION_POLICY"
        );
        Ok(next)
    }

    fn apply(&self, state: &mut State, head: &str) -> Result<()> {
        let next = self.validated_policy(state, head)?;
        let message = self.message()?;
        verify_role_signature(
            &state.policy.security_key,
            &message,
            &self.current_signature,
        )?;
        verify_role_signature(&next.security_key, &message, &self.new_signature)?;
        state.security_revision = state
            .security_revision
            .checked_add(1)
            .context("BOOT_SECURITY_REVISION")?;
        state.policy = next;
        if matches!(state.phase, Phase::Staged { .. } | Phase::Verified { .. }) {
            state.phase = if state.policy.allows(&state.active) {
                Phase::Stable
            } else {
                Phase::Rescue
            };
        }
        Ok(())
    }
}
