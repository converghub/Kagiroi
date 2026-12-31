#[cfg(target_arch = "aarch64")]
pub(crate) mod aarch_registration_core;
pub mod arch;
pub(crate) mod bootinfo_seal;
#[cfg(all(target_arch = "aarch64", kagiroi_linux_personality_active))]
pub(crate) mod call_filter_active;
#[cfg(all(target_arch = "aarch64", kagiroi_linux_personality_active))]
pub(crate) mod call_judgment;
#[cfg(kagiroi_linux_personality_active)]
pub(crate) mod child_completion;
#[cfg(all(target_arch = "aarch64", kagiroi_linux_personality_active))]
pub(crate) mod clone_child;
#[cfg(all(target_arch = "aarch64", kagiroi_linux_personality_active))]
pub(crate) mod compat_connection;
#[cfg(all(target_arch = "aarch64", kagiroi_linux_personality_active))]
pub(crate) mod compat_connection_active;
#[cfg(kagiroi_linux_personality_active)]
pub(crate) mod compat_service_binding;
#[cfg(all(target_arch = "aarch64", kagiroi_linux_personality_active))]
pub(crate) mod descriptor_io;
#[cfg(kagiroi_linux_personality_active)]
pub(crate) mod descriptor_retirement;
#[cfg(kagiroi_linux_personality_active)]
pub(crate) mod descriptor_table;
#[cfg(kagiroi_linux_personality_active)]
pub(crate) mod directory_context;
#[cfg(all(target_arch = "aarch64", kagiroi_linux_personality_active))]
pub(crate) mod event_upcall;
#[cfg(any(target_arch = "aarch64", target_arch = "x86_64"))]
pub(crate) mod execution_address_identity;
pub(crate) mod exit_completion;
pub(crate) mod exit_completion_core;
pub(crate) mod exit_completion_value;
#[cfg(kagiroi_linux_personality_active)]
pub(crate) mod filter_program_input;
#[cfg(kagiroi_linux_personality_active)]
pub(crate) mod filter_program_install;
#[cfg(all(target_arch = "aarch64", kagiroi_linux_personality_active))]
pub(crate) mod image_mutation_batch;
#[cfg(target_arch = "aarch64")]
pub(crate) mod image_replacement_observer;
#[cfg(all(target_arch = "aarch64", kagiroi_linux_personality_active))]
pub(crate) mod image_staging;
#[cfg(target_arch = "aarch64")]
pub(crate) mod initial_image;
#[cfg(target_arch = "aarch64")]
pub(crate) mod initial_spawn_endpoint;
#[cfg(target_arch = "aarch64")]
pub(crate) mod native_scope;
#[cfg(all(target_arch = "aarch64", kagiroi_linux_personality_active))]
pub(crate) mod own_image_custody;
pub mod pgfault;
#[cfg(all(target_arch = "aarch64", kagiroi_linux_personality_active))]
pub(crate) mod pid_domain;
#[cfg(all(target_arch = "aarch64", kagiroi_linux_personality_active))]
pub(crate) mod pid_domain_active;
pub mod pid_generation_core;
#[cfg(all(target_arch = "aarch64", kagiroi_linux_personality_active))]
pub(crate) mod resident_call;
#[cfg(all(target_arch = "aarch64", kagiroi_linux_personality_active))]
pub(crate) mod resident_connections;
#[cfg(all(target_arch = "aarch64", kagiroi_linux_personality_active))]
pub(crate) mod resident_task;
#[cfg(target_arch = "aarch64")]
pub(crate) mod retained_exit;
#[cfg(all(target_arch = "aarch64", kagiroi_linux_personality_active))]
pub(crate) mod ring_request;
#[cfg(all(target_arch = "aarch64", kagiroi_linux_personality_active))]
pub(crate) mod signal_target_core;
#[cfg(target_arch = "aarch64")]
pub(crate) mod succession;
#[cfg(target_arch = "aarch64")]
pub(crate) mod svc_redirect;
#[cfg(all(target_arch = "aarch64", kagiroi_linux_personality_active))]
pub(crate) mod task_signals;
#[cfg(all(target_arch = "aarch64", kagiroi_linux_personality_active))]
pub(crate) mod thread_exit;
#[cfg(all(target_arch = "aarch64", kagiroi_linux_personality_active))]
pub(crate) mod thread_membership;
pub(crate) mod unpublished_generation;
#[cfg(all(target_arch = "aarch64", kagiroi_linux_personality_active))]
pub(crate) mod view_output;

pub use arch::*;

#[cfg(all(target_arch = "aarch64", kagiroi_linux_personality_active))]
pub(crate) mod resident_descriptors;
#[cfg(all(target_arch = "aarch64", kagiroi_linux_personality_active))]
pub(crate) mod task_resources;
