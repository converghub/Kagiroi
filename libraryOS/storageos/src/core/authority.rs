#![allow(dead_code)]

use abi::storage::{
    STORAGE_AUTHORITY_ALLOW, STORAGE_AUTHORITY_DECISION_VERSION_V1,
    STORAGE_AUTHORITY_REJECT_MISSING_CAPABILITY, STORAGE_AUTHORITY_REJECT_UNKNOWN_NAMESPACE,
    STORAGE_BACKEND_KIND_SWAP_STORE, STORAGE_BACKEND_KIND_VIRTIO_BLOCK, STORAGE_EFFECT_FLUSH,
    STORAGE_EFFECT_IDENTIFY, STORAGE_EFFECT_READ, STORAGE_EFFECT_WRITE,
    STORAGE_NAMESPACE_CLASS_PERSISTENT_BLOCK, STORAGE_NAMESPACE_CLASS_SWAP_EPHEMERAL,
    STORAGE_NAMESPACE_DESCRIPTOR_VERSION_V1, StorageAuthorityDecisionV1,
    StorageNamespaceDescriptorV1, StorageOpcode,
};
use sha2::{Digest, Sha256};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StorageAuthorityError {
    InvalidVersion,
    UnknownNamespace,
    MissingCapability,
    LeaseRevoked,
    PolicyDenied,
    DecisionRejected,
    DigestMismatch,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NamespaceDescriptorRegistry {
    runtime_count: usize,
}

impl NamespaceDescriptorRegistry {
    pub const fn from_runtime_count(runtime_count: usize) -> Self {
        Self { runtime_count }
    }

    pub fn resolve(
        &self,
        namespace_id: u32,
    ) -> Result<StorageNamespaceDescriptorV1, StorageAuthorityError> {
        self.entries()
            .find(|entry| entry.namespace_id == namespace_id)
            .map(|entry| entry.descriptor())
            .ok_or(StorageAuthorityError::UnknownNamespace)
    }

    fn entries(&self) -> NamespaceDescriptorRegistryEntries {
        NamespaceDescriptorRegistryEntries {
            runtime_count: self.runtime_count,
            next_runtime_index: 0,
            yielded_swap: false,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct NamespaceDescriptorRegistryEntry {
    namespace_id: u32,
    namespace_class: u16,
    backend_kind: u16,
    allowed_effects: u32,
    policy_seed: &'static [u8],
    backend_seed: &'static [u8],
}

impl NamespaceDescriptorRegistryEntry {
    fn swap() -> Self {
        Self {
            namespace_id: abi::swap::SWAP_NAMESPACE_ID,
            namespace_class: STORAGE_NAMESPACE_CLASS_SWAP_EPHEMERAL,
            backend_kind: STORAGE_BACKEND_KIND_SWAP_STORE,
            allowed_effects: STORAGE_EFFECT_READ | STORAGE_EFFECT_WRITE | STORAGE_EFFECT_FLUSH,
            policy_seed: b"kagiroi.storage.namespace.swap.v1",
            backend_seed: b"kagiroi.storage.backend.swap.v1",
        }
    }

    fn runtime(namespace_id: u32) -> Self {
        Self {
            namespace_id,
            namespace_class: STORAGE_NAMESPACE_CLASS_PERSISTENT_BLOCK,
            backend_kind: STORAGE_BACKEND_KIND_VIRTIO_BLOCK,
            allowed_effects: STORAGE_EFFECT_READ
                | STORAGE_EFFECT_WRITE
                | STORAGE_EFFECT_FLUSH
                | STORAGE_EFFECT_IDENTIFY,
            policy_seed: b"kagiroi.storage.namespace.virtio.v1",
            backend_seed: b"kagiroi.storage.backend.virtio.v1",
        }
    }

    fn descriptor(&self) -> StorageNamespaceDescriptorV1 {
        build_descriptor(
            self.namespace_id,
            self.namespace_class,
            self.backend_kind,
            self.allowed_effects,
            self.policy_seed,
            self.backend_seed,
        )
    }
}

struct NamespaceDescriptorRegistryEntries {
    runtime_count: usize,
    next_runtime_index: usize,
    yielded_swap: bool,
}

impl Iterator for NamespaceDescriptorRegistryEntries {
    type Item = NamespaceDescriptorRegistryEntry;

    fn next(&mut self) -> Option<Self::Item> {
        if !self.yielded_swap {
            self.yielded_swap = true;
            return Some(NamespaceDescriptorRegistryEntry::swap());
        }

        if self.next_runtime_index >= self.runtime_count {
            return None;
        }
        let namespace_id = match u32::try_from(self.next_runtime_index) {
            Ok(namespace_id) => namespace_id,
            Err(_) => {
                self.next_runtime_index = self.runtime_count;
                return None;
            }
        };
        self.next_runtime_index += 1;
        Some(NamespaceDescriptorRegistryEntry::runtime(namespace_id))
    }
}

pub fn descriptor_for_namespace(
    namespace_id: u32,
    runtime_count: usize,
) -> Result<StorageNamespaceDescriptorV1, StorageAuthorityError> {
    NamespaceDescriptorRegistry::from_runtime_count(runtime_count).resolve(namespace_id)
}

pub fn authorize_request(
    descriptor: &StorageNamespaceDescriptorV1,
    opcode: StorageOpcode,
    seq_no: u64,
    token: u64,
) -> Result<StorageAuthorityDecisionV1, StorageAuthorityError> {
    validate_namespace_descriptor(descriptor)?;
    let requested_effects = effects_for_opcode(opcode);
    if requested_effects == 0 {
        return Err(StorageAuthorityError::PolicyDenied);
    }
    let decision_code = if (descriptor.allowed_effects & requested_effects) == requested_effects {
        STORAGE_AUTHORITY_ALLOW
    } else {
        STORAGE_AUTHORITY_REJECT_MISSING_CAPABILITY
    };
    let decision = StorageAuthorityDecisionV1 {
        version: STORAGE_AUTHORITY_DECISION_VERSION_V1,
        decision_code,
        opcode: opcode as u16,
        namespace_id: descriptor.namespace_id,
        allowed_effects: descriptor.allowed_effects,
        requested_effects,
        seq_no,
        token,
        lease_epoch: descriptor.lease_epoch,
        journal_epoch: descriptor.journal_epoch,
        namespace_descriptor_digest: digest_namespace_descriptor(descriptor),
        policy_digest: descriptor.policy_digest,
    };
    validate_authority_decision(&decision, descriptor)?;
    Ok(decision)
}

pub fn reject_unknown_namespace_decision(
    namespace_id: u32,
    opcode: StorageOpcode,
    seq_no: u64,
    token: u64,
) -> StorageAuthorityDecisionV1 {
    StorageAuthorityDecisionV1 {
        version: STORAGE_AUTHORITY_DECISION_VERSION_V1,
        decision_code: STORAGE_AUTHORITY_REJECT_UNKNOWN_NAMESPACE,
        opcode: opcode as u16,
        namespace_id,
        allowed_effects: 0,
        requested_effects: effects_for_opcode(opcode),
        seq_no,
        token,
        lease_epoch: 0,
        journal_epoch: 0,
        namespace_descriptor_digest: [0; 32],
        policy_digest: [0; 32],
    }
}

pub fn validate_namespace_descriptor(
    descriptor: &StorageNamespaceDescriptorV1,
) -> Result<(), StorageAuthorityError> {
    if descriptor.version != STORAGE_NAMESPACE_DESCRIPTOR_VERSION_V1 {
        return Err(StorageAuthorityError::InvalidVersion);
    }
    if descriptor.lease_expiry_ticks != 0 && descriptor.lease_epoch == 0 {
        return Err(StorageAuthorityError::LeaseRevoked);
    }
    if descriptor.allowed_effects == 0 {
        return Err(StorageAuthorityError::MissingCapability);
    }
    Ok(())
}

pub fn validate_authority_decision(
    decision: &StorageAuthorityDecisionV1,
    descriptor: &StorageNamespaceDescriptorV1,
) -> Result<(), StorageAuthorityError> {
    if decision.version != STORAGE_AUTHORITY_DECISION_VERSION_V1 {
        return Err(StorageAuthorityError::InvalidVersion);
    }
    if decision.namespace_id != descriptor.namespace_id {
        return Err(StorageAuthorityError::DigestMismatch);
    }
    if decision.namespace_descriptor_digest != digest_namespace_descriptor(descriptor) {
        return Err(StorageAuthorityError::DigestMismatch);
    }
    if decision.policy_digest != descriptor.policy_digest {
        return Err(StorageAuthorityError::DigestMismatch);
    }
    if decision.lease_epoch != descriptor.lease_epoch {
        return Err(StorageAuthorityError::LeaseRevoked);
    }
    if decision.decision_code != STORAGE_AUTHORITY_ALLOW {
        return Err(StorageAuthorityError::DecisionRejected);
    }
    if (descriptor.allowed_effects & decision.requested_effects) != decision.requested_effects {
        return Err(StorageAuthorityError::MissingCapability);
    }
    Ok(())
}

pub fn digest_namespace_descriptor(descriptor: &StorageNamespaceDescriptorV1) -> [u8; 32] {
    let mut hasher = Sha256::new();
    hasher.update(b"kagiroi.storage.namespace_descriptor.v1");
    hasher.update(descriptor.version.to_le_bytes());
    hasher.update(descriptor.flags.to_le_bytes());
    hasher.update(descriptor.namespace_id.to_le_bytes());
    hasher.update(descriptor.namespace_class.to_le_bytes());
    hasher.update(descriptor.backend_kind.to_le_bytes());
    hasher.update(descriptor.allowed_effects.to_le_bytes());
    hasher.update(descriptor.capability_rights.to_le_bytes());
    hasher.update(descriptor.lease_epoch.to_le_bytes());
    hasher.update(descriptor.lease_expiry_ticks.to_le_bytes());
    hasher.update(descriptor.journal_epoch.to_le_bytes());
    hasher.update(descriptor.policy_digest);
    hasher.update(descriptor.backend_digest);
    finalize_digest(hasher)
}

pub fn digest_authority_decision(decision: &StorageAuthorityDecisionV1) -> [u8; 32] {
    let mut hasher = Sha256::new();
    hasher.update(b"kagiroi.storage.authority_decision.v1");
    hasher.update(decision.version.to_le_bytes());
    hasher.update(decision.decision_code.to_le_bytes());
    hasher.update(decision.opcode.to_le_bytes());
    hasher.update(decision.namespace_id.to_le_bytes());
    hasher.update(decision.allowed_effects.to_le_bytes());
    hasher.update(decision.requested_effects.to_le_bytes());
    hasher.update(decision.seq_no.to_le_bytes());
    hasher.update(decision.token.to_le_bytes());
    hasher.update(decision.lease_epoch.to_le_bytes());
    hasher.update(decision.journal_epoch.to_le_bytes());
    hasher.update(decision.namespace_descriptor_digest);
    hasher.update(decision.policy_digest);
    finalize_digest(hasher)
}

pub(crate) fn build_descriptor(
    namespace_id: u32,
    namespace_class: u16,
    backend_kind: u16,
    allowed_effects: u32,
    policy_seed: &[u8],
    backend_seed: &[u8],
) -> StorageNamespaceDescriptorV1 {
    StorageNamespaceDescriptorV1 {
        version: STORAGE_NAMESPACE_DESCRIPTOR_VERSION_V1,
        flags: 0,
        namespace_id,
        namespace_class,
        backend_kind,
        allowed_effects,
        capability_rights: allowed_effects,
        lease_epoch: 1,
        lease_expiry_ticks: 0,
        journal_epoch: 1,
        policy_digest: seed_digest(policy_seed, namespace_id),
        backend_digest: seed_digest(backend_seed, namespace_id),
    }
}

fn effects_for_opcode(opcode: StorageOpcode) -> u32 {
    match opcode {
        StorageOpcode::Read => STORAGE_EFFECT_READ,
        StorageOpcode::Write => STORAGE_EFFECT_WRITE,
        StorageOpcode::Flush => STORAGE_EFFECT_FLUSH,
        StorageOpcode::Identify => STORAGE_EFFECT_IDENTIFY,
    }
}

fn seed_digest(seed: &[u8], namespace_id: u32) -> [u8; 32] {
    let mut hasher = Sha256::new();
    hasher.update(seed);
    hasher.update(namespace_id.to_le_bytes());
    finalize_digest(hasher)
}

fn finalize_digest(hasher: Sha256) -> [u8; 32] {
    let digest = hasher.finalize();
    let mut out = [0u8; 32];
    out.copy_from_slice(digest.as_slice());
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn public_descriptor_resolver_uses_registry_fail_closed() {
        assert_eq!(
            descriptor_for_namespace(99, 1),
            Err(StorageAuthorityError::UnknownNamespace)
        );
    }

    #[test]
    fn authority_decision_binds_descriptor_digest() {
        let descriptor = descriptor_for_namespace(0, 1).expect("descriptor");
        let decision =
            authorize_request(&descriptor, StorageOpcode::Write, 7, 9).expect("decision");

        assert_eq!(decision.decision_code, STORAGE_AUTHORITY_ALLOW);
        assert_eq!(
            decision.namespace_descriptor_digest,
            digest_namespace_descriptor(&descriptor)
        );
        assert!(validate_authority_decision(&decision, &descriptor).is_ok());
    }

    #[test]
    fn authority_decision_rejects_missing_effect() {
        let mut descriptor = descriptor_for_namespace(0, 1).expect("descriptor");
        descriptor.allowed_effects = STORAGE_EFFECT_READ;

        assert_eq!(
            authorize_request(&descriptor, StorageOpcode::Write, 7, 9),
            Err(StorageAuthorityError::DecisionRejected)
        );
    }
}
