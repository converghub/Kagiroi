use crate::{
    argv::Parsed, native_guest::workload::Containerization, policy::Policy, protected_data as data,
    shapes,
};
use std::{io, path::PathBuf};

pub(super) const LAUNCHER: &str =
    "scripts/tests/kagiroi_mac_vz_containerization_controller_test.sh";
pub(super) const FLAG: &str = "--boundary-policy-capture";
pub(super) const RUNNER: &str = "out/swiftpm/containerization-controller-v1/out/Products/Debug/kagiroi-containerization-execution-binding-diagnostic";
pub(super) const BOOT: &str = "out/run/containerization-boot-input-materialization-v1";
pub(super) const BUILDER: &str = "out/run/containerization-boundary-policy-builder-input-v1";
pub(super) const BUILDER_RECORD: &str = "boundary-policy-builder-input.json";
pub(super) const EVIDENCE_PREFIX: &str = "containerization-boundary-policy-capture-v1-";
/// `bash`, the launcher, the flag, four path and digest pairs, the evidence root.
pub(super) const COMMAND_LENGTH: usize = 12;

/// The only workload this binary starts in a VM.
pub const MODE: Containerization = Containerization::BoundaryPolicyCapture;
pub const CLASS: &str = "descendant-contained";
pub const CONTAINMENT_SCOPE: &str = "containerization_guest_workload_only";
pub(super) const TERMINAL_CONTRACT: &str =
    "ContainerizationBoundaryPolicyExecutionDomainTerminalV1";

pub(super) fn workload_root(source: &str) -> String {
    format!("out/run/boundary_policy-workload-input-v1-{source}")
}

/// The recorded name of a VM workload. See `Containerization` for why the
/// workloads that no longer run still have one.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Domain {
    mode: Containerization,
}
impl Domain {
    pub fn new(mode: Containerization) -> Self {
        Self { mode }
    }
    pub fn name(self) -> &'static str {
        use Containerization::*;
        match self.mode {
            VmLifecycle => "vm_lifecycle",
            OuterKvmKernelBuild => "outer_kvm_kernel_build",
            OuterKvmDeviceObservation => "outer_kvm_device_observation",
            OuterKvmNestedQemuObservation => "outer_kvm_nested_qemu_observation",
            SurfaceCapture => "surface_capture",
            HelloHotloadCapture => "hello_hotload_capture",
            InputVmCapture => "input_vm_capture",
            BoundaryPolicyCapture => "boundary_policy_capture",
        }
    }
}

#[derive(Clone, Debug)]
pub(super) struct Input {
    pub root: PathBuf,
    pub digest: String,
}

/// Parsed with the existing policy grammar. Its fields cannot be supplied by
/// a deserialized/self-attested projection, and it grants no execution.
#[derive(Clone, Debug)]
pub struct Command {
    pub(super) runner: PathBuf,
    pub(super) runner_digest: String,
    pub(super) boot: Input,
    pub(super) builder: Input,
    pub(super) workload: Input,
    pub(super) evidence: PathBuf,
}
impl Command {
    pub fn parse(policy: &Policy, parsed: &Parsed, redacted: bool) -> io::Result<Self> {
        let class = parsed.execution_class.as_deref().unwrap_or("");
        if class != CLASS {
            return Err(data::invalid("containerization_projection_class_invalid"));
        }
        if let Some(reason) = shapes::classify_containerization(policy, class, parsed, redacted) {
            return Err(data::invalid(&reason));
        }
        Self::from_admitted(class, &parsed.command)
    }

    /// The positional grammar of a command whose broker options and shape
    /// the pre-exec stage already admitted with `shapes::classify_containerization`.
    /// The exact length and every digest/absolute field are checked again
    /// here; nothing is inferred from a missing element.
    pub fn from_admitted(class: &str, command: &[Vec<u8>]) -> io::Result<Self> {
        if class != CLASS {
            return Err(data::invalid("containerization_projection_class_invalid"));
        }
        let args: Vec<&str> = command
            .iter()
            .map(|s| {
                std::str::from_utf8(s)
                    .map_err(|_| data::invalid("containerization_projection_path_encoding"))
            })
            .collect::<io::Result<_>>()?;
        let digest = |v: &str| v.strip_prefix("sha256:").is_some_and(data::hex64);
        if args.len() != COMMAND_LENGTH
            || args[..3] != ["bash", LAUNCHER, FLAG]
            || (3..COMMAND_LENGTH).any(|i| {
                if i % 2 == 0 {
                    !digest(args[i])
                } else {
                    !args[i].starts_with('/')
                }
            })
        {
            return Err(data::invalid(
                "containerization_lifecycle_command_shape_invalid",
            ));
        }
        let pair = |index: usize| Input {
            root: PathBuf::from(args[index]),
            digest: args[index + 1].into(),
        };
        Ok(Self {
            runner: args[3].into(),
            runner_digest: args[4].into(),
            boot: pair(5),
            builder: pair(7),
            workload: pair(9),
            evidence: args[11].into(),
        })
    }
}
