pub const RT_FOREIGN_BOUNDARY_SCHEMA_V1: &str = "kagiroi.rt.foreign_boundary.v1";

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct RtForeignBoundarySurfaceV1 {
    pub abi_semantics_in_kernel: bool,
    pub pointer_validated: bool,
    pub bounds_checked: bool,
    pub receipt_required: bool,
    pub trace_required: bool,
    pub compat_success_without_trace: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RtForeignBoundaryError {
    AbiSemanticsInKernel,
    PointerNotValidated,
    BoundsMissing,
    ReceiptNotRequired,
    TraceNotRequired,
    CompatSuccessWithoutTrace,
}

pub fn validate_rt_foreign_boundary(
    surface: &RtForeignBoundarySurfaceV1,
) -> Result<(), RtForeignBoundaryError> {
    if surface.abi_semantics_in_kernel {
        return Err(RtForeignBoundaryError::AbiSemanticsInKernel);
    }
    if !surface.pointer_validated {
        return Err(RtForeignBoundaryError::PointerNotValidated);
    }
    if !surface.bounds_checked {
        return Err(RtForeignBoundaryError::BoundsMissing);
    }
    if !surface.receipt_required {
        return Err(RtForeignBoundaryError::ReceiptNotRequired);
    }
    if !surface.trace_required {
        return Err(RtForeignBoundaryError::TraceNotRequired);
    }
    if surface.compat_success_without_trace {
        return Err(RtForeignBoundaryError::CompatSuccessWithoutTrace);
    }
    Ok(())
}

pub const fn rt_foreign_boundary_fixture() -> RtForeignBoundarySurfaceV1 {
    RtForeignBoundarySurfaceV1 {
        abi_semantics_in_kernel: false,
        pointer_validated: true,
        bounds_checked: true,
        receipt_required: true,
        trace_required: true,
        compat_success_without_trace: false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rt_foreign_boundary_accepts_user_space_boundary_only() {
        assert_eq!(
            validate_rt_foreign_boundary(&rt_foreign_boundary_fixture()),
            Ok(())
        );
    }

    #[test]
    fn rt_foreign_boundary_rejects_kernel_abi_semantics() {
        let mut surface = rt_foreign_boundary_fixture();
        surface.abi_semantics_in_kernel = true;
        assert_eq!(
            validate_rt_foreign_boundary(&surface),
            Err(RtForeignBoundaryError::AbiSemanticsInKernel)
        );
    }
}
