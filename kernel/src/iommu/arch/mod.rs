#[cfg(all(target_arch = "aarch64", not(test)))]
pub(in crate::iommu) mod aarch64;
mod disabled;
#[cfg(all(target_arch = "x86_64", not(test)))]
pub(in crate::iommu) mod x86_64;

#[cfg(all(target_arch = "aarch64", not(test)))]
pub(crate) use aarch64::init;
pub(crate) use disabled::backend_label;
#[cfg(any(test, target_arch = "x86_64"))]
pub(crate) use disabled::enforcement_mode;
#[cfg(all(target_arch = "x86_64", not(test)))]
pub(crate) use x86_64::init;

#[cfg(all(target_arch = "x86_64", not(test)))]
pub(in crate::iommu) mod fw_cfg {
    pub use super::x86_64::fw_cfg::read_fw_cfg_file;
}

#[cfg(all(target_arch = "aarch64", not(test)))]
pub(in crate::iommu) mod fw_cfg {
    pub use super::aarch64::fw_cfg::read_fw_cfg_file;
}
