pub const RESEARCH_TO_PR_SURFACE_SCHEMA_V1: &str = "kagiroi.improvementd.research_to_pr.surface.v1";

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ResearchToPrRequestV1<'a> {
    pub claim_binding_digest: &'a str,
    pub invariant_digest: &'a str,
    pub allowed_path_count: usize,
    pub negative_case_count: usize,
    pub rollback_plan_digest: &'a str,
    pub codex_may_approve: bool,
    pub direct_merge: bool,
    pub release_proof: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ResearchToPrError {
    MissingClaimBinding,
    MissingInvariant,
    MissingAllowedPath,
    MissingNegativeCorpus,
    MissingRollback,
    CodexApprovalForbidden,
    DirectMergeForbidden,
    ReleaseProofForbidden,
}

pub fn validate_research_to_pr_request(
    request: &ResearchToPrRequestV1<'_>,
) -> Result<(), ResearchToPrError> {
    if !valid_digest(request.claim_binding_digest) {
        return Err(ResearchToPrError::MissingClaimBinding);
    }
    if !valid_digest(request.invariant_digest) {
        return Err(ResearchToPrError::MissingInvariant);
    }
    if request.allowed_path_count == 0 {
        return Err(ResearchToPrError::MissingAllowedPath);
    }
    if request.negative_case_count == 0 {
        return Err(ResearchToPrError::MissingNegativeCorpus);
    }
    if !valid_digest(request.rollback_plan_digest) {
        return Err(ResearchToPrError::MissingRollback);
    }
    if request.codex_may_approve {
        return Err(ResearchToPrError::CodexApprovalForbidden);
    }
    if request.direct_merge {
        return Err(ResearchToPrError::DirectMergeForbidden);
    }
    if request.release_proof {
        return Err(ResearchToPrError::ReleaseProofForbidden);
    }
    Ok(())
}

fn valid_digest(value: &str) -> bool {
    value.strip_prefix("sha256:").is_some_and(|digest| {
        digest.len() == 64 && digest.bytes().all(|byte| byte.is_ascii_hexdigit())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const D: &str = "sha256:dddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddd";

    fn request() -> ResearchToPrRequestV1<'static> {
        ResearchToPrRequestV1 {
            claim_binding_digest: D,
            invariant_digest: D,
            allowed_path_count: 3,
            negative_case_count: 6,
            rollback_plan_digest: D,
            codex_may_approve: false,
            direct_merge: false,
            release_proof: false,
        }
    }

    #[test]
    fn rejects_codex_approval() {
        let mut request = request();
        request.codex_may_approve = true;
        assert_eq!(
            validate_research_to_pr_request(&request),
            Err(ResearchToPrError::CodexApprovalForbidden)
        );
    }
}
