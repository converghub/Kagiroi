//! Shared, policy-data-only digests for initial-image registration.
//!
//! The raw `EnvCreateRequestV3` builder and its submission custody deliberately
//! live in IOOS.  Keeping only deterministic digest helpers here prevents a
//! consumer from detaching a copyable Kernel request from the exact plan and
//! cleanup factory that must accompany its one-shot submission.

use abi::proof::Digest256;
use sha2::{Digest as _, Sha256};

use crate::namespace_plan::{CapabilityGrant, NamespaceProvisioningPlan};

const PLAN_DOMAIN_V1: &[u8] = b"kagiroi.initial_image.plan.v1\0";
const IMAGE_DOMAIN_V1: &[u8] = b"kagiroi.initial_image.resolved_image.v1\0";

fn update_len_prefixed(hasher: &mut Sha256, bytes: &[u8]) {
    hasher.update((bytes.len() as u64).to_le_bytes());
    hasher.update(bytes);
}

fn update_grants(hasher: &mut Sha256, grants: &[CapabilityGrant]) {
    hasher.update((grants.len() as u64).to_le_bytes());
    for grant in grants {
        hasher.update(grant.domain.as_raw().to_le_bytes());
        hasher.update(grant.capability.res_id.to_le_bytes());
        hasher.update(grant.capability.rights.to_le_bytes());
        hasher.update(grant.capability.mac.to_le_bytes());
        hasher.update([grant.rollback_posture as u8]);
    }
    // Exact existing grants retain their digest. An explicit readonly delivery
    // binds its Source and signed preview without inventing a resident alias.
    if grants.iter().any(|g| g.readonly_target.is_some()) {
        hasher.update(b"kagiroi.initial_image.readonly-target.v1\0");
        for (index, grant) in grants.iter().enumerate() {
            if let Some(p) = grant.readonly_target {
                hasher.update((index as u64).to_le_bytes());
                hasher.update(p.version.to_le_bytes());
                hasher.update(p.size.to_le_bytes());
                hasher.update(p.flags.to_le_bytes());
                hasher.update(p.capability.res_id.to_le_bytes());
                hasher.update(p.capability.rights.to_le_bytes());
                hasher.update(p.capability.mac.to_le_bytes());
                hasher.update(p.resource_incarnation.to_le_bytes());
            }
        }
    }
}

/// Canonical digest of the exact namespace/capability/ACL plan selected by a
/// libOS. Struct padding and host endianness never enter the digest.
pub fn initial_image_plan_digest_v1(plan: &NamespaceProvisioningPlan) -> Digest256 {
    let mut hasher = Sha256::new();
    hasher.update(PLAN_DOMAIN_V1);
    let namespace = plan.namespace_config();
    hasher.update(namespace.version.to_le_bytes());
    hasher.update(namespace.reserved0.to_le_bytes());
    hasher.update(namespace.fs.raw().to_le_bytes());
    hasher.update(namespace.net.raw().to_le_bytes());
    hasher.update(namespace.pid.raw().to_le_bytes());
    match plan.bootstrap_reserved_target_pid() {
        Some(pid) => {
            hasher.update([1]);
            hasher.update(pid.to_le_bytes());
        }
        None => hasher.update([0, 0, 0, 0, 0]),
    }
    match plan.libos_domain() {
        Some(domain) => {
            hasher.update([1]);
            hasher.update(domain.to_le_bytes());
        }
        None => hasher.update([0, 0, 0]),
    }
    update_grants(&mut hasher, plan.capabilities());
    update_grants(&mut hasher, plan.optional_capabilities());
    hasher.update((plan.iommu_bindings().len() as u64).to_le_bytes());
    for grant in plan.iommu_bindings() {
        for cap in [grant.controller_root, grant.binding] {
            hasher.update(cap.res_id.to_le_bytes());
            hasher.update(cap.rights.to_le_bytes());
            hasher.update(cap.mac.to_le_bytes());
        }
        hasher.update(grant.purpose.to_le_bytes());
        hasher.update(grant.endpoint.to_le_bytes());
        hasher.update(grant.hardware_domain.to_le_bytes());
        hasher.update(grant.binding_generation.to_le_bytes());
    }
    hasher.update([u8::from(plan.fs_allow_all())]);
    match plan.input_lifecycle() {
        Some(record) => {
            hasher.update([1]);
            hasher.update(record.encode());
        }
        None => hasher.update([0]),
    }
    hasher.update((plan.fs_rules().len() as u64).to_le_bytes());
    for rule in plan.fs_rules() {
        update_len_prefixed(&mut hasher, rule.as_bytes());
    }
    Digest256::from_bytes(hasher.finalize().into())
}

/// Domain-separated digest for caller-supplied resolved image bytes. This
/// helper neither proves loader consumption nor retains an immutable snapshot.
pub fn initial_image_resolved_bytes_digest_v1(bytes: &[u8]) -> Digest256 {
    let mut hasher = Sha256::new();
    hasher.update(IMAGE_DOMAIN_V1);
    update_len_prefixed(&mut hasher, bytes);
    Digest256::from_bytes(hasher.finalize().into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plan_digest_changes_with_exact_plan() {
        let first = NamespaceProvisioningPlan::root();
        let mut second = NamespaceProvisioningPlan::root();
        second
            .select_bootstrap_reserved_target(2)
            .expect("reserved target policy");
        assert_ne!(
            initial_image_plan_digest_v1(&first),
            initial_image_plan_digest_v1(&second)
        );
    }

    #[test]
    fn resolved_image_digest_is_domain_separated_and_content_exact() {
        let first = initial_image_resolved_bytes_digest_v1(b"image-a");
        let repeated = initial_image_resolved_bytes_digest_v1(b"image-a");
        let second = initial_image_resolved_bytes_digest_v1(b"image-b");
        assert_eq!(first, repeated);
        assert_ne!(first, second);
        assert!(!first.is_zero());
    }
}
