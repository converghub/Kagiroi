//! Closed record variants for the existing exact guest entries. These values
//! describe custody; they grant neither execution nor live acceptance.
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Qemu {
    DawnVirglShared,
}

/// Only `BoundaryPolicyCapture` is executed. The other names are left because
/// `identity.rs` still lists them in its test, and the boundary policy pins
/// that file's digest; remove them together with the pin.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Containerization {
    VmLifecycle,
    OuterKvmKernelBuild,
    OuterKvmDeviceObservation,
    OuterKvmNestedQemuObservation,
    SurfaceCapture,
    HelloHotloadCapture,
    InputVmCapture,
    BoundaryPolicyCapture,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "backend",
    content = "workload",
    rename_all = "snake_case",
    deny_unknown_fields
)]
pub enum Workload {
    QemuHvf(Qemu),
    Containerization(Containerization),
}

impl Workload {
    pub fn execution_class(self) -> &'static str {
        match self {
            Self::QemuHvf(_) => "qemu-guest-contained",
            Self::Containerization(_) => "descendant-contained",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn backend_cannot_borrow_another_workloads_class() {
        assert_eq!(
            Workload::Containerization(Containerization::BoundaryPolicyCapture).execution_class(),
            "descendant-contained"
        );
        assert_eq!(
            json!(Workload::QemuHvf(Qemu::DawnVirglShared)),
            json!({"backend":"qemu_hvf","workload":"dawn_virgl_shared"})
        );
        for value in [
            json!({"backend":"containerization","workload":"dawn_virgl_shared"}),
            json!({"backend":"qemu_hvf","workload":"boundary_policy_capture"}),
            json!({"backend":"qemu_hvf","workload":"dawn_virgl_shared","auth":true}),
            json!({"backend":"unknown","workload":"dawn_virgl_shared"}),
        ] {
            assert!(serde_json::from_value::<Workload>(value).is_err());
        }
    }
}
