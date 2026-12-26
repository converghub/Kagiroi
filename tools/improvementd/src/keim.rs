#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum KeimValidationError {
    MissingResource,
    ForbiddenCapability,
    MissingProof,
    MissingFuel,
    TraceIdZero,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct KeimExtensionManifestV1<'a> {
    pub name: &'a str,
    pub required_resources: &'a [&'a str],
    pub forbidden_capabilities: &'a [&'a str],
    pub proof_contract: &'a str,
    pub fuel_limit: u64,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct KeimExtensionReceiptV1<'a> {
    pub manifest_name: &'a str,
    pub trace_id_hi: u64,
    pub trace_id_lo: u64,
    pub proof_digest: [u8; 32],
    pub fuel_used: u64,
}

pub fn validate_keim_manifest(
    manifest: &KeimExtensionManifestV1<'_>,
) -> Result<(), KeimValidationError> {
    if manifest.required_resources.is_empty() {
        return Err(KeimValidationError::MissingResource);
    }
    if manifest
        .forbidden_capabilities
        .contains(&"kernel_state_write")
    {
        return Err(KeimValidationError::ForbiddenCapability);
    }
    if manifest.proof_contract.trim().is_empty() {
        return Err(KeimValidationError::MissingProof);
    }
    if manifest.fuel_limit == 0 {
        return Err(KeimValidationError::MissingFuel);
    }
    Ok(())
}

pub fn validate_keim_receipt(
    manifest: &KeimExtensionManifestV1<'_>,
    receipt: &KeimExtensionReceiptV1<'_>,
) -> Result<(), KeimValidationError> {
    validate_keim_manifest(manifest)?;
    if receipt.trace_id_hi == 0 && receipt.trace_id_lo == 0 {
        return Err(KeimValidationError::TraceIdZero);
    }
    if receipt.proof_digest.iter().all(|b| *b == 0) {
        return Err(KeimValidationError::MissingProof);
    }
    if receipt.fuel_used > manifest.fuel_limit {
        return Err(KeimValidationError::MissingFuel);
    }
    Ok(())
}
