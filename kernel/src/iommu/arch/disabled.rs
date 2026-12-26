#[cfg(any(test, target_arch = "x86_64"))]
use crate::iommu::backend::IommuEnforcementModeV1;

#[cfg(any(test, target_arch = "x86_64"))]
pub(crate) fn enforcement_mode() -> IommuEnforcementModeV1 {
    IommuEnforcementModeV1::Disabled
}

pub(crate) fn backend_label() -> &'static str {
    "disabled"
}

#[cfg(test)]
mod tests {
    use super::*;
    use abi::iommu::IommuError;

    #[test]
    fn adapter_without_activation_contract_is_strictly_disabled() {
        assert_eq!(
            enforcement_mode().require_hardware_enforced(),
            Err(IommuError::HardwareEnforcementRequired)
        );
    }
}
