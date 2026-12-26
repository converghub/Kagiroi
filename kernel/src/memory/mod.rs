pub mod allocator_provenance_core;
pub mod arch;
#[cfg(all(target_arch = "aarch64", kagiroi_linux_personality_active))]
pub(crate) mod boot_catalog_pages;
#[cfg(all(target_arch = "aarch64", kagiroi_linux_personality_active))]
pub(crate) mod bounded_user_text;
#[cfg(target_arch = "aarch64")]
pub(crate) mod capability_input;
pub(crate) mod chunked_records;
#[cfg(target_arch = "aarch64")]
pub(crate) mod endpoint_mmio_core;
pub(crate) mod execution_address_identity_core;
#[cfg(all(target_arch = "aarch64", kagiroi_linux_personality_active))]
pub(crate) mod file_window;
#[cfg(target_arch = "aarch64")]
pub(crate) mod image_copy;
#[cfg(target_arch = "aarch64")]
pub(crate) mod image_entry;
#[cfg(kagiroi_linux_personality_active)]
pub(crate) mod io_copy;
#[cfg(target_arch = "aarch64")]
pub(crate) mod irq_ring_allocation;
pub mod mapping_lease;
#[cfg(all(target_arch = "aarch64", kagiroi_linux_personality_active))]
pub(crate) mod memory_change_gate;
#[cfg(kagiroi_linux_personality_active)]
pub(crate) mod page_backing;
#[cfg(target_arch = "aarch64")]
pub(crate) mod page_resource_publication;
#[cfg(target_arch = "aarch64")]
pub(crate) mod physical_access;
#[cfg(target_arch = "aarch64")]
pub(crate) mod physical_access_core;
pub mod proc_mem;
#[cfg(target_arch = "aarch64")]
pub(crate) mod proc_mem_group_exit_core;
pub(crate) mod ram_resource;
#[cfg(all(target_arch = "aarch64", kagiroi_linux_personality_active))]
mod shared_mapping_arguments;
#[cfg(all(target_arch = "aarch64", kagiroi_linux_personality_active))]
pub(crate) mod shared_mapping_fork;
#[cfg(all(target_arch = "aarch64", kagiroi_linux_personality_active))]
pub(crate) mod shared_mapping_install;
#[cfg(kagiroi_linux_personality_active)]
pub(crate) mod shared_mapping_owner;
#[cfg(all(target_arch = "aarch64", kagiroi_linux_personality_active))]
pub(crate) mod shared_mapping_transaction;
#[cfg(all(target_arch = "aarch64", kagiroi_linux_personality_active))]
pub(crate) mod shared_object;
#[cfg(all(
    target_arch = "aarch64",
    target_os = "none",
    kagiroi_linux_personality_active
))]
pub(crate) mod shared_object_io;

pub mod maptx;
pub mod reclaim;

#[cfg(target_arch = "x86_64")]
pub use arch::{register_fb_pfns_raw, register_irq_line_raw};

#[cfg(all(target_arch = "aarch64", kagiroi_linux_personality_active))]
pub(crate) mod descriptor_mapping;

#[cfg(kagiroi_linux_personality_active)]
pub(crate) mod data_ceiling;
