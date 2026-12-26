include!("shared_constants.rs");

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum AutogenesisProfile {
    QemuAarch64Virt,
    QemuAarch64Storage,
}

impl AutogenesisProfile {
    pub(super) fn parse(value: &str) -> Result<Self> {
        match value {
            "qemu-aarch64-virt" => Ok(Self::QemuAarch64Virt),
            other => bail!(
                "unsupported autogenesis QEMU profile {other}; supported profiles: qemu-aarch64-virt"
            ),
        }
    }

    pub(super) fn as_str(self) -> &'static str {
        match self {
            Self::QemuAarch64Virt => "qemu-aarch64-virt",
            Self::QemuAarch64Storage => "qemu-aarch64-storage",
        }
    }

    pub(super) fn arch(self) -> TargetArch {
        match self {
            Self::QemuAarch64Virt | Self::QemuAarch64Storage => TargetArch::Aarch64,
        }
    }

    pub(super) fn arch_label(self) -> &'static str {
        match self {
            Self::QemuAarch64Virt | Self::QemuAarch64Storage => "aarch64",
        }
    }

    pub(super) fn qemu_extra_args(self, vmstate_path: &Path) -> Vec<String> {
        match self {
            Self::QemuAarch64Virt | Self::QemuAarch64Storage => vec![
                "-drive".to_string(),
                format!(
                    "if=none,id={QMP_VMSTATE_DRIVE_ID},node-name={QMP_VMSTATE_NODE},format=qcow2,file={}",
                    vmstate_path.display()
                ),
                "-device".to_string(),
                format!("virtio-blk-device,drive={QMP_VMSTATE_DRIVE_ID},bus=virtio-mmio-bus.5"),
                "-device".to_string(),
                "virtio-keyboard-device,id=autogenesis-kbd0,bus=virtio-mmio-bus.6,display=video0"
                    .to_string(),
            ],
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum SnapshotBackend {
    QmpSavevmInternal,
    QmpSnapshotJob,
}

impl SnapshotBackend {
    pub(super) fn parse(value: &str) -> Result<Self> {
        match value {
            "qmp-savevm-internal" => Ok(Self::QmpSavevmInternal),
            "qmp-snapshot-job" => Ok(Self::QmpSnapshotJob),
            other => bail!(
                "unsupported autogenesis snapshot backend {other}; supported backends: qmp-savevm-internal, qmp-snapshot-job"
            ),
        }
    }

    pub(super) fn as_str(self) -> &'static str {
        match self {
            Self::QmpSavevmInternal => "qmp-savevm-internal",
            Self::QmpSnapshotJob => "qmp-snapshot-job",
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum AutogenesisMode {
    ReleaseStrict,
    FastInteractive,
    NightLab,
}

impl AutogenesisMode {
    pub(super) fn parse(value: &str) -> Result<Self> {
        match value {
            "release-strict" => Ok(Self::ReleaseStrict),
            "fast-interactive" => Ok(Self::FastInteractive),
            "night-lab" => Ok(Self::NightLab),
            _ => bail!(
                "unsupported autogenesis mode {value}; expected release-strict|fast-interactive|night-lab"
            ),
        }
    }

    pub(super) fn as_str(self) -> &'static str {
        match self {
            Self::ReleaseStrict => "release-strict",
            Self::FastInteractive => "fast-interactive",
            Self::NightLab => "night-lab",
        }
    }
}
