#[cfg(unix)]
pub(crate) mod boot_selector;
mod build_volume;
pub(crate) mod desktop_home;
#[cfg(unix)]
mod guest_boot_image;
pub(crate) mod guest_boot_trial;
#[cfg(unix)]
pub(crate) mod guest_service_edit;
pub mod persist_reboot;
pub(crate) mod persist_stop;
pub(crate) mod persist_window;
pub mod virtio_blk;

mod workspace_image;
