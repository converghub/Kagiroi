use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::fmt;

pub const EPISODE_CONTRACT_SCHEMA_VERSION_V1: u32 = 1;
pub const EPISODE_CONTRACT_SCHEMA_VERSION_V2: u32 = 2;
pub const EPISODE_VALIDATION_SCHEMA_VERSION_V1: u32 = 1;
pub const EPISODE_VALIDATION_REASON_NOT_APPLICABLE: &str = "not_applicable";

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct EpisodeContractV1 {
    pub schema_version: u32,
    pub episode_id: String,
    #[serde(alias = "workspace")]
    pub workspace_id: String,
    pub goal: String,
    pub policy_token: EpisodePolicyTokenV1,
    pub allowed_mutations: Vec<String>,
    #[serde(default)]
    pub actual_diff_paths: Vec<String>,
    pub evidence_bundle: EpisodeEvidenceBundleV1,
    #[serde(default)]
    pub required_contracts: Vec<EpisodeRequiredContractV1>,
    #[serde(alias = "rollback")]
    pub rollback_receipt: EpisodeRollbackReceiptV1,
    #[serde(default)]
    pub rollback_baseline_digest: Option<String>,
    #[serde(default)]
    pub verifier_transcript_digest: Option<String>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct EpisodePolicyTokenV1 {
    pub token_id: String,
    pub issuer: String,
    pub trace_id: u64,
    pub expires_ms: u64,
    pub policy_rev: u64,
    #[serde(default)]
    pub signature_digest: Option<String>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct EpisodeEvidenceBundleV1 {
    pub bundle_id: String,
    pub trace_id: u64,
    pub artifacts: Vec<EpisodeEvidenceArtifactV1>,
    #[serde(default)]
    pub merkle_root: Option<String>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct EpisodeEvidenceArtifactV1 {
    pub kind: String,
    pub uri: String,
    pub digest: String,
    #[serde(default)]
    pub merkle_leaf_digest: Option<String>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct EpisodeRollbackReceiptV1 {
    pub receipt_id: String,
    pub strategy: String,
    pub target_baseline: String,
    #[serde(default)]
    pub baseline_digest: Option<String>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct EpisodeRequiredContractV1 {
    pub contract_id: String,
    pub verdict: String,
    pub acceptance_eligible: bool,
    pub report_digest: String,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct EpisodeValidationReportV1 {
    pub schema_version: u32,
    pub accepted: bool,
    pub blocked: bool,
    pub blocking_reason: String,
    pub episode_id: String,
    pub workspace_id: String,
    pub trace_id: u64,
    pub policy_token_id: String,
    pub allowed_mutation_count: usize,
    pub evidence_artifact_count: usize,
    pub rollback_receipt_id: String,
}

pub const KEIM_SOURCE_EPISODE_RECEIPT_SCHEMA_V1: &str =
    "kagiroi.improvementd.keim_source_episode_receipt.v1";

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct KeimSourceEpisodeReceiptV1 {
    pub schema: &'static str,
    pub episode_id: String,
    pub replay_ref: String,
    pub source_episode_required: bool,
    pub replay_ref_required: bool,
    pub release_proof: bool,
    pub acceptance_eligible: bool,
    pub direct_merge: bool,
}

pub fn keim_source_episode_receipt(
    episode_id: impl Into<String>,
    replay_ref: impl Into<String>,
) -> KeimSourceEpisodeReceiptV1 {
    KeimSourceEpisodeReceiptV1 {
        schema: KEIM_SOURCE_EPISODE_RECEIPT_SCHEMA_V1,
        episode_id: episode_id.into(),
        replay_ref: replay_ref.into(),
        source_episode_required: true,
        replay_ref_required: true,
        release_proof: false,
        acceptance_eligible: false,
        direct_merge: false,
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum EpisodeValidationError {
    InvalidSchemaVersion,
    MissingEpisodeId,
    MissingWorkspaceId,
    MissingGoal,
    MissingPolicyToken,
    PolicyTraceIdZero,
    PolicyRevZero,
    PolicyExpired,
    MissingAllowedMutations,
    InvalidMutationPath,
    MissingEvidenceBundle,
    EvidenceTraceMismatch,
    MissingEvidenceArtifact,
    MissingEvidenceDigest,
    MissingRollbackReceipt,
    MissingPolicySignature,
    MissingEvidenceBundleRoot,
    EvidenceBundleRootMismatch,
    MissingEvidenceArtifactMerkleInclusion,
    MissingDiffCoverage,
    DiffOutsideAllowedMutations,
    MissingRequiredContract,
    RequiredContractInvalid,
    ArtifactStreamIncomplete,
    MissingRollbackBaselineDigest,
    RollbackBaselineDigestMismatch,
    MissingVerifierTranscriptDigest,
}

impl EpisodeValidationError {
    pub fn code(self) -> &'static str {
        match self {
            Self::InvalidSchemaVersion => "invalid_schema_version",
            Self::MissingEpisodeId => "missing_episode_id",
            Self::MissingWorkspaceId => "missing_workspace_id",
            Self::MissingGoal => "missing_goal",
            Self::MissingPolicyToken => "missing_policy_token",
            Self::PolicyTraceIdZero => "policy_trace_id_zero",
            Self::PolicyRevZero => "policy_rev_zero",
            Self::PolicyExpired => "policy_expired",
            Self::MissingAllowedMutations => "missing_allowed_mutations",
            Self::InvalidMutationPath => "invalid_mutation_path",
            Self::MissingEvidenceBundle => "missing_evidence_bundle",
            Self::EvidenceTraceMismatch => "evidence_trace_mismatch",
            Self::MissingEvidenceArtifact => "missing_evidence_artifact",
            Self::MissingEvidenceDigest => "missing_evidence_digest",
            Self::MissingRollbackReceipt => "missing_rollback_receipt",
            Self::MissingPolicySignature => "missing_policy_signature",
            Self::MissingEvidenceBundleRoot => "missing_evidence_bundle_root",
            Self::EvidenceBundleRootMismatch => "evidence_bundle_root_mismatch",
            Self::MissingEvidenceArtifactMerkleInclusion => {
                "missing_evidence_artifact_merkle_inclusion"
            }
            Self::MissingDiffCoverage => "missing_diff_coverage",
            Self::DiffOutsideAllowedMutations => "diff_outside_allowed_mutations",
            Self::MissingRequiredContract => "missing_required_contract",
            Self::RequiredContractInvalid => "required_contract_invalid",
            Self::ArtifactStreamIncomplete => "artifact_stream_incomplete",
            Self::MissingRollbackBaselineDigest => "missing_rollback_baseline_digest",
            Self::RollbackBaselineDigestMismatch => "rollback_baseline_digest_mismatch",
            Self::MissingVerifierTranscriptDigest => "missing_verifier_transcript_digest",
        }
    }
}

impl fmt::Display for EpisodeValidationError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.code())
    }
}

impl std::error::Error for EpisodeValidationError {}

pub fn validate_episode_contract(
    contract: &EpisodeContractV1,
    now_ms: u64,
) -> Result<EpisodeValidationReportV1, EpisodeValidationError> {
    validate_contract_shape(contract, now_ms)?;
    Ok(accepted_report(contract))
}

pub fn evaluate_episode_contract(
    contract: &EpisodeContractV1,
    now_ms: u64,
) -> EpisodeValidationReportV1 {
    match validate_episode_contract(contract, now_ms) {
        Ok(report) => report,
        Err(error) => blocked_report(contract, error),
    }
}

fn validate_contract_shape(
    contract: &EpisodeContractV1,
    now_ms: u64,
) -> Result<(), EpisodeValidationError> {
    if !matches!(
        contract.schema_version,
        EPISODE_CONTRACT_SCHEMA_VERSION_V1 | EPISODE_CONTRACT_SCHEMA_VERSION_V2
    ) {
        return Err(EpisodeValidationError::InvalidSchemaVersion);
    }
    if blank(&contract.episode_id) {
        return Err(EpisodeValidationError::MissingEpisodeId);
    }
    if blank(&contract.workspace_id) {
        return Err(EpisodeValidationError::MissingWorkspaceId);
    }
    if blank(&contract.goal) {
        return Err(EpisodeValidationError::MissingGoal);
    }

    let policy = &contract.policy_token;
    if blank(&policy.token_id) || blank(&policy.issuer) {
        return Err(EpisodeValidationError::MissingPolicyToken);
    }
    if policy.trace_id == 0 {
        return Err(EpisodeValidationError::PolicyTraceIdZero);
    }
    if policy.policy_rev == 0 {
        return Err(EpisodeValidationError::PolicyRevZero);
    }
    if policy.expires_ms <= now_ms {
        return Err(EpisodeValidationError::PolicyExpired);
    }

    if contract.allowed_mutations.is_empty() {
        return Err(EpisodeValidationError::MissingAllowedMutations);
    }
    if contract
        .allowed_mutations
        .iter()
        .any(|path| !allowed_mutation_path_is_safe(path))
    {
        return Err(EpisodeValidationError::InvalidMutationPath);
    }

    let bundle = &contract.evidence_bundle;
    if blank(&bundle.bundle_id) {
        return Err(EpisodeValidationError::MissingEvidenceBundle);
    }
    if bundle.trace_id != policy.trace_id {
        return Err(EpisodeValidationError::EvidenceTraceMismatch);
    }
    if bundle.artifacts.is_empty() {
        return Err(EpisodeValidationError::MissingEvidenceArtifact);
    }
    if bundle.artifacts.iter().any(|artifact| {
        blank(&artifact.kind) || blank(&artifact.uri) || !digest_is_bound(&artifact.digest)
    }) {
        return Err(EpisodeValidationError::MissingEvidenceDigest);
    }

    let rollback = &contract.rollback_receipt;
    if blank(&rollback.receipt_id) || blank(&rollback.strategy) || blank(&rollback.target_baseline)
    {
        return Err(EpisodeValidationError::MissingRollbackReceipt);
    }
    if contract.schema_version == EPISODE_CONTRACT_SCHEMA_VERSION_V2 {
        validate_contract_v2_bindings(contract)?;
    }

    Ok(())
}

fn validate_contract_v2_bindings(
    contract: &EpisodeContractV1,
) -> Result<(), EpisodeValidationError> {
    if !sha256_hex_is_bound(contract.policy_token.signature_digest.as_deref()) {
        return Err(EpisodeValidationError::MissingPolicySignature);
    }
    let Some(expected_root) = contract.evidence_bundle.merkle_root.as_deref() else {
        return Err(EpisodeValidationError::MissingEvidenceBundleRoot);
    };
    if !sha256_hex_is_bound(Some(expected_root)) {
        return Err(EpisodeValidationError::MissingEvidenceBundleRoot);
    }
    validate_evidence_artifact_merkle_inclusion(&contract.evidence_bundle.artifacts)?;
    let actual_root = evidence_bundle_merkle_root_hex(&contract.evidence_bundle.artifacts)
        .ok_or(EpisodeValidationError::MissingEvidenceBundleRoot)?;
    if !hex_eq(expected_root, &actual_root) {
        return Err(EpisodeValidationError::EvidenceBundleRootMismatch);
    }

    if contract.actual_diff_paths.is_empty() {
        return Err(EpisodeValidationError::MissingDiffCoverage);
    }
    for path in &contract.actual_diff_paths {
        if !allowed_mutation_path_is_safe(path)
            || !contract
                .allowed_mutations
                .iter()
                .any(|pattern| mutation_path_matches_pattern(path, pattern))
        {
            return Err(EpisodeValidationError::DiffOutsideAllowedMutations);
        }
    }

    if contract.required_contracts.is_empty() {
        return Err(EpisodeValidationError::MissingRequiredContract);
    }
    for required in &contract.required_contracts {
        if blank(&required.contract_id)
            || !required.acceptance_eligible
            || required.verdict != "pass"
            || !sha256_hex_is_bound(Some(&required.report_digest))
        {
            if required.contract_id == "klog2.artifact_stream.v1" {
                return Err(EpisodeValidationError::ArtifactStreamIncomplete);
            }
            return Err(EpisodeValidationError::RequiredContractInvalid);
        }
    }
    if !contract
        .required_contracts
        .iter()
        .any(|required| required.contract_id == "klog2.artifact_stream.v1")
    {
        return Err(EpisodeValidationError::ArtifactStreamIncomplete);
    }

    let Some(receipt_baseline) = contract.rollback_receipt.baseline_digest.as_deref() else {
        return Err(EpisodeValidationError::MissingRollbackBaselineDigest);
    };
    let Some(contract_baseline) = contract.rollback_baseline_digest.as_deref() else {
        return Err(EpisodeValidationError::MissingRollbackBaselineDigest);
    };
    if !sha256_hex_is_bound(Some(receipt_baseline)) || !sha256_hex_is_bound(Some(contract_baseline))
    {
        return Err(EpisodeValidationError::MissingRollbackBaselineDigest);
    }
    if !hex_eq(receipt_baseline, contract_baseline) {
        return Err(EpisodeValidationError::RollbackBaselineDigestMismatch);
    }
    if !sha256_hex_is_bound(contract.verifier_transcript_digest.as_deref()) {
        return Err(EpisodeValidationError::MissingVerifierTranscriptDigest);
    }

    Ok(())
}

fn validate_evidence_artifact_merkle_inclusion(
    artifacts: &[EpisodeEvidenceArtifactV1],
) -> Result<(), EpisodeValidationError> {
    for artifact in artifacts {
        let expected_leaf = hex_lower(&evidence_artifact_leaf_digest(artifact));
        let Some(bound_leaf) = artifact.merkle_leaf_digest.as_deref() else {
            return Err(EpisodeValidationError::MissingEvidenceArtifactMerkleInclusion);
        };
        if !sha256_hex_is_bound(Some(bound_leaf)) || !hex_eq(bound_leaf, &expected_leaf) {
            return Err(EpisodeValidationError::MissingEvidenceArtifactMerkleInclusion);
        }
    }
    Ok(())
}

fn accepted_report(contract: &EpisodeContractV1) -> EpisodeValidationReportV1 {
    report(contract, true, EPISODE_VALIDATION_REASON_NOT_APPLICABLE)
}

fn blocked_report(
    contract: &EpisodeContractV1,
    error: EpisodeValidationError,
) -> EpisodeValidationReportV1 {
    report(contract, false, error.code())
}

fn report(contract: &EpisodeContractV1, accepted: bool, reason: &str) -> EpisodeValidationReportV1 {
    EpisodeValidationReportV1 {
        schema_version: EPISODE_VALIDATION_SCHEMA_VERSION_V1,
        accepted,
        blocked: !accepted,
        blocking_reason: reason.to_string(),
        episode_id: contract.episode_id.clone(),
        workspace_id: contract.workspace_id.clone(),
        trace_id: contract.policy_token.trace_id,
        policy_token_id: contract.policy_token.token_id.clone(),
        allowed_mutation_count: contract.allowed_mutations.len(),
        evidence_artifact_count: contract.evidence_bundle.artifacts.len(),
        rollback_receipt_id: contract.rollback_receipt.receipt_id.clone(),
    }
}

fn blank(value: &str) -> bool {
    value.trim().is_empty()
}

fn allowed_mutation_path_is_safe(path: &str) -> bool {
    let trimmed = path.trim();
    if trimmed.is_empty()
        || trimmed.starts_with('/')
        || trimmed.starts_with('\\')
        || trimmed.contains('\0')
    {
        return false;
    }

    let normalized = trimmed.replace('\\', "/");
    normalized
        .split('/')
        .all(|component| !matches!(component, "" | "." | ".." | ".git"))
}

fn mutation_path_matches_pattern(path: &str, pattern: &str) -> bool {
    let normalized_path = path.trim().replace('\\', "/");
    let normalized_pattern = pattern.trim().replace('\\', "/");
    if let Some(prefix) = normalized_pattern.strip_suffix("/**") {
        return normalized_path == prefix
            || normalized_path
                .strip_prefix(prefix)
                .map(|rest| rest.starts_with('/'))
                .unwrap_or(false);
    }
    wildcard_match(&normalized_pattern, &normalized_path)
}

fn wildcard_match(pattern: &str, value: &str) -> bool {
    let pattern = pattern.as_bytes();
    let value = value.as_bytes();
    let (mut p, mut v) = (0usize, 0usize);
    let mut star = None;
    let mut star_value = 0usize;
    while v < value.len() {
        if p < pattern.len() && pattern[p] == value[v] {
            p += 1;
            v += 1;
        } else if p < pattern.len() && pattern[p] == b'*' {
            star = Some(p);
            p += 1;
            star_value = v;
        } else if let Some(star_pos) = star {
            p = star_pos + 1;
            star_value += 1;
            v = star_value;
        } else {
            return false;
        }
    }
    while p < pattern.len() && pattern[p] == b'*' {
        p += 1;
    }
    p == pattern.len()
}

fn digest_is_bound(digest: &str) -> bool {
    let trimmed = digest.trim();
    trimmed.len() >= 16
        && trimmed.bytes().all(|byte| byte.is_ascii_hexdigit())
        && trimmed.bytes().any(|byte| byte != b'0')
}

fn sha256_hex_is_bound(digest: Option<&str>) -> bool {
    let Some(raw) = digest else {
        return false;
    };
    let trimmed = raw.trim();
    trimmed.len() == 64
        && trimmed.bytes().all(|byte| byte.is_ascii_hexdigit())
        && trimmed.bytes().any(|byte| byte != b'0')
}

fn evidence_bundle_merkle_root_hex(artifacts: &[EpisodeEvidenceArtifactV1]) -> Option<String> {
    let mut leaves = artifacts
        .iter()
        .map(evidence_artifact_leaf_digest)
        .collect::<Vec<_>>();
    if leaves.is_empty() {
        return None;
    }
    leaves.sort();
    while leaves.len() > 1 {
        let mut next = Vec::with_capacity(leaves.len().div_ceil(2));
        for pair in leaves.chunks(2) {
            let right = pair.get(1).unwrap_or(&pair[0]);
            next.push(evidence_merkle_parent(pair[0], *right));
        }
        leaves = next;
    }
    Some(hex_lower(&leaves[0]))
}

fn evidence_artifact_leaf_digest(artifact: &EpisodeEvidenceArtifactV1) -> [u8; 32] {
    let mut hasher = Sha256::new();
    hasher.update(b"kagiroi.evidence_bundle.artifact.v2\0");
    hasher.update(artifact.kind.as_bytes());
    hasher.update([0]);
    hasher.update(artifact.uri.as_bytes());
    hasher.update([0]);
    hasher.update(artifact.digest.trim().as_bytes());
    finalize_sha256(hasher)
}

fn evidence_merkle_parent(left: [u8; 32], right: [u8; 32]) -> [u8; 32] {
    let mut hasher = Sha256::new();
    hasher.update(b"kagiroi.evidence_bundle.node.v2\0");
    hasher.update(left);
    hasher.update(right);
    finalize_sha256(hasher)
}

fn finalize_sha256(hasher: Sha256) -> [u8; 32] {
    let digest = hasher.finalize();
    let mut out = [0u8; 32];
    out.copy_from_slice(&digest);
    out
}

fn hex_lower(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        out.push(HEX[(byte >> 4) as usize] as char);
        out.push(HEX[(byte & 0x0f) as usize] as char);
    }
    out
}

fn hex_eq(left: &str, right: &str) -> bool {
    left.eq_ignore_ascii_case(right)
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW_MS: u64 = 1_000;

    fn contract() -> EpisodeContractV1 {
        EpisodeContractV1 {
            schema_version: EPISODE_CONTRACT_SCHEMA_VERSION_V1,
            episode_id: "ep-wayland-b7".to_string(),
            workspace_id: "kagiroi-main".to_string(),
            goal: "Wayland B7 acceptance".to_string(),
            policy_token: EpisodePolicyTokenV1 {
                token_id: "policy-20260507-b3".to_string(),
                issuer: "workspaceos".to_string(),
                trace_id: 42,
                expires_ms: NOW_MS + 60_000,
                policy_rev: 7,
                signature_digest: None,
            },
            allowed_mutations: vec![
                "libraryOS/displayos/**".to_string(),
                "xtask/src/cmd/initial_*.rs".to_string(),
            ],
            actual_diff_paths: Vec::new(),
            evidence_bundle: EpisodeEvidenceBundleV1 {
                bundle_id: "bundle-wayland-b7".to_string(),
                trace_id: 42,
                artifacts: vec![EpisodeEvidenceArtifactV1 {
                    kind: "wayland_audit.strict".to_string(),
                    uri: "out/review/wayland-audit.json".to_string(),
                    digest: "8affb4088affb4088affb4088affb408".to_string(),
                    merkle_leaf_digest: None,
                }],
                merkle_root: None,
            },
            required_contracts: Vec::new(),
            rollback_receipt: EpisodeRollbackReceiptV1 {
                receipt_id: "rollback-wayland-b7".to_string(),
                strategy: "git-revert".to_string(),
                target_baseline: "HEAD~1".to_string(),
                baseline_digest: None,
            },
            rollback_baseline_digest: None,
            verifier_transcript_digest: None,
        }
    }

    fn digest(byte: u8) -> String {
        hex_lower(&[byte; 32])
    }

    fn v2_contract() -> EpisodeContractV1 {
        let mut contract = contract();
        contract.schema_version = EPISODE_CONTRACT_SCHEMA_VERSION_V2;
        contract.policy_token.signature_digest = Some(digest(0x11));
        contract.actual_diff_paths = vec![
            "libraryOS/displayos/src/runtime/tasks/wayland_runtime/core.rs".to_string(),
            "xtask/src/cmd/initial_export.rs".to_string(),
        ];
        contract
            .evidence_bundle
            .artifacts
            .push(EpisodeEvidenceArtifactV1 {
                kind: "artifact_stream_report".to_string(),
                uri: "out/review/artifact-stream-report.json".to_string(),
                digest: digest(0x22),
                merkle_leaf_digest: None,
            });
        for artifact in &mut contract.evidence_bundle.artifacts {
            artifact.merkle_leaf_digest = Some(hex_lower(&evidence_artifact_leaf_digest(artifact)));
        }
        contract.evidence_bundle.merkle_root =
            evidence_bundle_merkle_root_hex(&contract.evidence_bundle.artifacts);
        contract.required_contracts = vec![
            EpisodeRequiredContractV1 {
                contract_id: "klog2.artifact_stream.v1".to_string(),
                verdict: "pass".to_string(),
                acceptance_eligible: true,
                report_digest: digest(0x33),
            },
            EpisodeRequiredContractV1 {
                contract_id: "wayland.presentable_surface.v1".to_string(),
                verdict: "pass".to_string(),
                acceptance_eligible: true,
                report_digest: digest(0x44),
            },
        ];
        contract.rollback_receipt.baseline_digest = Some(digest(0x55));
        contract.rollback_baseline_digest = Some(digest(0x55));
        contract.verifier_transcript_digest = Some(digest(0x66));
        contract
    }

    #[test]
    fn complete_episodes_pass_and_each_broken_binding_is_rejected() {
        use EpisodeValidationError as E;
        for complete in [contract(), v2_contract()] {
            assert!(
                validate_episode_contract(&complete, NOW_MS)
                    .unwrap()
                    .accepted
            );
        }
        type Break = fn(&mut EpisodeContractV1);
        let broken: [(Break, E); 13] = [
            (|c| c.policy_token.token_id.clear(), E::MissingPolicyToken),
            (|c| c.policy_token.expires_ms = NOW_MS, E::PolicyExpired),
            (
                |c| c.allowed_mutations.push("../kernel/src/cap.rs".into()),
                E::InvalidMutationPath,
            ),
            (
                |c| c.actual_diff_paths.push("kernel/src/cap/table.rs".into()),
                E::DiffOutsideAllowedMutations,
            ),
            (
                |c| c.evidence_bundle.trace_id = 41,
                E::EvidenceTraceMismatch,
            ),
            (
                |c| c.evidence_bundle.artifacts[0].digest = "0".repeat(32),
                E::MissingEvidenceDigest,
            ),
            (
                |c| c.evidence_bundle.artifacts[0].merkle_leaf_digest = None,
                E::MissingEvidenceArtifactMerkleInclusion,
            ),
            (
                |c| c.evidence_bundle.artifacts[0].merkle_leaf_digest = Some(digest(0x99)),
                E::MissingEvidenceArtifactMerkleInclusion,
            ),
            (
                |c| c.evidence_bundle.merkle_root = Some(digest(0x88)),
                E::EvidenceBundleRootMismatch,
            ),
            (
                |c| c.required_contracts[1].verdict = "invalid".into(),
                E::RequiredContractInvalid,
            ),
            (
                |c| c.required_contracts[0].acceptance_eligible = false,
                E::ArtifactStreamIncomplete,
            ),
            (
                |c| c.rollback_receipt.target_baseline.clear(),
                E::MissingRollbackReceipt,
            ),
            (
                |c| c.rollback_baseline_digest = Some(digest(0x77)),
                E::RollbackBaselineDigestMismatch,
            ),
        ];
        for (break_it, expected) in broken {
            let mut episode = v2_contract();
            break_it(&mut episode);
            let report = evaluate_episode_contract(&episode, NOW_MS);
            assert!(!report.accepted && report.blocked, "{expected:?}");
            assert_eq!(report.blocking_reason, expected.code());
        }
    }
}
