#[cfg(all(target_arch = "aarch64", kagiroi_linux_personality_active))]
pub(crate) use crate::iommu::arch::aarch64::fw_cfg::read_linux_compat_boot_file0;
pub use crate::iommu::arch::fw_cfg::read_fw_cfg_file;
