//! xtask における StorageOS / VirtIO block device support.

use super::persist_stop::{STOP_DISK_ID, StorageWriteStop};
use crate::env::arch::TargetArch;
use std::path::{Path, PathBuf};

pub(crate) const DEFAULT_DRIVE_ID: &str = "virtio-blk0";

/// QEMU frontend accounting for the one private disk of a build. Backend
/// and backing-file counters cover different work and are never added here.
#[derive(Debug, serde::Deserialize, serde::Serialize)]
pub(crate) struct WorkspaceBlockStats {
    rd_bytes: u64,
    wr_bytes: u64,
    rd_operations: u64,
    wr_operations: u64,
    flush_operations: u64,
    rd_total_time_ns: u64,
    wr_total_time_ns: u64,
    flush_total_time_ns: u64,
}

pub(crate) fn workspace_block_stats(rows: &serde_json::Value) -> Option<WorkspaceBlockStats> {
    let mut drives = rows
        .as_array()?
        .iter()
        .filter(|row| row["device"] == DEFAULT_DRIVE_ID);
    let drive = drives.next()?;
    if drives.next().is_some() {
        return None;
    }
    serde_json::from_value(drive.get("stats")?.clone()).ok()
}

/// QEMU 起動時に VirtIO ブロックデバイスを追加するための設定値（雛形）。
#[derive(Debug, Default, Clone)]
pub struct VirtioBlkConfig {
    pub image: Option<PathBuf>,
    pub readonly: bool,
    pub device_id: Option<u8>,
    pub extra: Option<String>,
    pub(crate) write_stop: Option<StorageWriteStop>,
}

impl VirtioBlkConfig {
    pub fn with_image<P: AsRef<Path>>(path: P) -> Self {
        Self {
            image: Some(path.as_ref().to_path_buf()),
            readonly: false,
            device_id: None,
            extra: None,
            write_stop: None,
        }
    }

    pub fn with_extra<S: Into<String>>(mut self, extra: S) -> Self {
        let s = extra.into();
        if !s.trim().is_empty() {
            self.extra = Some(s);
        }
        self
    }
}

/// `cargo run --package xtask -- run --virtio-blk <img>` 用の QEMU args を追加する。
pub fn apply_virtio_blk_args(config: &VirtioBlkConfig, args: &mut Vec<String>, arch: TargetArch) {
    apply_virtio_blk_profile(config, args, arch, false);
}

pub(crate) fn apply_virtio_blk_profile(
    config: &VirtioBlkConfig,
    args: &mut Vec<String>,
    arch: TargetArch,
    standard_pci_iommu: bool,
) {
    if let Some(image) = &config.image {
        let iommu_on = args.iter().any(|s| s.contains("virtio-iommu-pci"));
        let drive_id = config
            .device_id
            .map(|id| format!("virtio-blk{}", id))
            .unwrap_or_else(|| DEFAULT_DRIVE_ID.to_string());

        if let Some(stop) = config.write_stop {
            args.extend(["-blockdev".into(), stop.blockdev(image).to_string()]);
        } else {
            args.push("-drive".to_string());
            args.push(format!(
                "if=none,id={},format=raw,file={}",
                drive_id,
                image.display()
            ));
        }

        let mut device_arg = match arch {
            TargetArch::Aarch64 if !standard_pci_iommu => {
                let bus_index = config.device_id.unwrap_or(0);
                format!(
                    "virtio-blk-device,drive={},bus=virtio-mmio-bus.{}",
                    drive_id, bus_index
                )
            }
            _ => format!("virtio-blk-pci,drive={}", drive_id),
        };
        if config.readonly {
            device_arg.push_str(",readonly=on");
        }
        if config.write_stop.is_some() {
            device_arg.push_str(&format!(",id={STOP_DISK_ID},werror=stop"));
        }
        if let Some(extra) = config.extra.as_ref() {
            let trimmed = extra.trim();
            if !trimmed.is_empty() {
                device_arg.push(',');
                device_arg.push_str(trimmed);
            }
        }
        if standard_pci_iommu {
            device_arg.push_str(",iommu_platform=on,disable-legacy=on");
        } else if matches!(arch, TargetArch::X86_64) {
            // IOMMU 検証用途: virtio-iommu が有効な場合は IOMMU 経由にする
            if iommu_on && !device_arg.contains("iommu_platform=") {
                device_arg.push_str(",iommu_platform=on");
            }
            if !device_arg.contains("disable-legacy=") {
                device_arg.push_str(",disable-legacy=on");
            }
        }

        args.push("-device".to_string());
        args.push(device_arg);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn apply_aarch64_standard_iommu_profile_uses_modern_pci_block() {
        let mut args = Vec::new();
        let cfg = VirtioBlkConfig::with_image("disk.raw");
        apply_virtio_blk_profile(&cfg, &mut args, TargetArch::Aarch64, true);
        assert_eq!(
            args,
            vec![
                "-drive",
                "if=none,id=virtio-blk0,format=raw,file=disk.raw",
                "-device",
                "virtio-blk-pci,drive=virtio-blk0,iommu_platform=on,disable-legacy=on",
            ]
        );
    }

    #[test]
    fn apply_x86_virtio_blk_uses_pci_defaults_and_iommu_when_present() {
        let mut args = vec!["-device".to_string(), "virtio-iommu-pci".to_string()];
        let cfg = VirtioBlkConfig::with_image("disk.raw");

        apply_virtio_blk_args(&cfg, &mut args, TargetArch::X86_64);

        assert_eq!(
            args,
            vec![
                "-device",
                "virtio-iommu-pci",
                "-drive",
                "if=none,id=virtio-blk0,format=raw,file=disk.raw",
                "-device",
                "virtio-blk-pci,drive=virtio-blk0,iommu_platform=on,disable-legacy=on",
            ]
        );
    }

    #[test]
    fn apply_aarch64_virtio_blk_uses_mmio_bus_and_extra_options() {
        let mut args = Vec::new();
        let mut cfg = VirtioBlkConfig::with_image(Path::new("disk.raw")).with_extra("serial=vd0");
        cfg.device_id = Some(3);
        cfg.readonly = true;

        apply_virtio_blk_args(&cfg, &mut args, TargetArch::Aarch64);

        assert_eq!(
            args,
            vec![
                "-drive",
                "if=none,id=virtio-blk3,format=raw,file=disk.raw",
                "-device",
                "virtio-blk-device,drive=virtio-blk3,bus=virtio-mmio-bus.3,readonly=on,serial=vd0",
            ]
        );
    }
    #[test]
    fn workspace_block_stats_require_one_complete_matching_frontend() {
        use serde_json::json;
        let counts = json!({"rd_bytes":4096,"wr_bytes":0,"rd_operations":1,"wr_operations":0,
            "flush_operations":0,"rd_total_time_ns":72,"wr_total_time_ns":0,"flush_total_time_ns":0});
        let row = json!({"device":super::DEFAULT_DRIVE_ID,"stats":counts,
            "parent":{"device":super::DEFAULT_DRIVE_ID,"stats":{"wr_bytes":999}}});
        let unrelated = json!({"device":"other","stats":counts});
        assert_eq!(
            super::workspace_block_stats(&json!([unrelated, row]))
                .unwrap()
                .wr_bytes,
            0
        );
        assert!(super::workspace_block_stats(&json!([row, row])).is_none());
        assert!(super::workspace_block_stats(&json!([unrelated])).is_none());
        assert!(
            super::workspace_block_stats(
                &json!([{"device":super::DEFAULT_DRIVE_ID,"stats":{"rd_bytes":0}}])
            )
            .is_none()
        );
    }
}
