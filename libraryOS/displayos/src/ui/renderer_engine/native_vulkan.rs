use super::RenderBackendKindV1;

pub const GUEST_NATIVE_VULKAN_BACKEND_CLAIM_SCHEMA_V1: &str =
    "kagiroi.displayos.guest_native_vulkan_backend_claim.v1";
pub const GUEST_VULKAN_LOADER_SYMBOL_TABLE_SCHEMA_V1: &str =
    "kagiroi.displayos.guest_vulkan_loader_symbol_table.v1";
pub const GUEST_VULKAN_DEVICE_BOOTSTRAP_SCHEMA_V1: &str =
    "kagiroi.displayos.guest_vulkan_device_bootstrap.v1";
pub const GUEST_VULKAN_SWAPCHAIN_PRESENT_SCHEMA_V1: &str =
    "kagiroi.displayos.guest_vulkan_swapchain_present.v1";
pub const GUEST_VULKAN_REQUIRED_SYMBOLS_V1: [&str; 10] = [
    "vkGetInstanceProcAddr",
    "vkCreateInstance",
    "vkEnumeratePhysicalDevices",
    "vkCreateDevice",
    "vkGetDeviceProcAddr",
    "vkCreateSwapchainKHR",
    "vkAcquireNextImageKHR",
    "vkQueuePresentKHR",
    "vkDestroySwapchainKHR",
    "vkDestroyInstance",
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GuestVulkanLoaderSymbolTableReceiptV1 {
    pub schema: &'static str,
    pub status: &'static str,
    pub symbol_count: u16,
    pub required_symbol_count: u16,
    pub resolved_required_symbol_count: u16,
    pub actual_guest_loader_symbols_bound: bool,
    pub loader_symbol_table_declared: bool,
    pub host_only_claim: bool,
    pub screenshot_is_proof: bool,
    pub release_proof: bool,
    pub acceptance_eligible: bool,
    pub blocking_reason: &'static str,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GuestVulkanDeviceBootstrapReceiptV1 {
    pub schema: &'static str,
    pub status: &'static str,
    pub loader_symbols_bound: bool,
    pub physical_device_count: u16,
    pub queue_family_count: u16,
    pub selected_queue_family_index: u16,
    pub device_handle_nonzero: bool,
    pub actual_guest_vk_device_created: bool,
    pub actual_guest_swapchain_created: bool,
    pub actual_guest_frame_presented: bool,
    pub host_only_claim: bool,
    pub screenshot_is_proof: bool,
    pub primary_native_path_proof: bool,
    pub release_proof: bool,
    pub acceptance_eligible: bool,
    pub blocking_reason: &'static str,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GuestVulkanSwapchainPresentReceiptV1 {
    pub schema: &'static str,
    pub status: &'static str,
    pub device_bootstrap_bound: bool,
    pub swapchain_bridge_declared: bool,
    pub present_telemetry_declared: bool,
    pub surface_handle_bound: bool,
    pub swapchain_handle_nonzero: bool,
    pub swapchain_image_count: u16,
    pub acquired_image_index: u16,
    pub present_id: u64,
    pub actual_guest_vk_device_created: bool,
    pub actual_guest_swapchain_created: bool,
    pub actual_guest_frame_presented: bool,
    pub host_only_claim: bool,
    pub screenshot_is_proof: bool,
    pub primary_native_path_proof: bool,
    pub release_proof: bool,
    pub acceptance_eligible: bool,
    pub blocking_reason: &'static str,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GuestNativeVulkanBackendClaimInputV1 {
    pub displayos_guest_backend_declared: bool,
    pub loader_symbol_table_declared: bool,
    pub device_bootstrap_declared: bool,
    pub swapchain_bridge_declared: bool,
    pub present_telemetry_declared: bool,
    pub command_plan_bound: bool,
    pub guest_loader_symbols_bound: bool,
    pub guest_device_created: bool,
    pub guest_swapchain_created: bool,
    pub guest_presented_frame: bool,
    pub guest_runtime_execution_claim: bool,
    pub host_smoke_only_claim: bool,
    pub screenshot_only_claim: bool,
    pub release_proof: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GuestNativeVulkanBackendClaimReceiptV1 {
    pub schema: &'static str,
    pub status: &'static str,
    pub backend_primary: &'static str,
    pub backend_fallback: &'static str,
    pub displayos_guest_backend_declared: bool,
    pub loader_symbol_table_declared: bool,
    pub device_bootstrap_declared: bool,
    pub swapchain_bridge_declared: bool,
    pub present_telemetry_declared: bool,
    pub command_plan_bound: bool,
    pub displayos_guest_path_declared: bool,
    pub displayos_guest_runtime_execution_proof: bool,
    pub actual_guest_loader_symbols_bound: bool,
    pub actual_guest_vk_device_created: bool,
    pub actual_guest_swapchain_created: bool,
    pub actual_guest_frame_presented: bool,
    pub guest_runtime_execution_claim: bool,
    pub host_smoke_only_claim: bool,
    pub screenshot_is_proof: bool,
    pub primary_native_path_proof: bool,
    pub release_proof: bool,
    pub release_proof_blocked_until_primary_native_path_proof: bool,
    pub acceptance_eligible: bool,
    pub blocking_reason: &'static str,
}

pub const fn guest_native_vulkan_backend_claim_input_unavailable()
-> GuestNativeVulkanBackendClaimInputV1 {
    GuestNativeVulkanBackendClaimInputV1 {
        displayos_guest_backend_declared: true,
        loader_symbol_table_declared: false,
        device_bootstrap_declared: false,
        swapchain_bridge_declared: false,
        present_telemetry_declared: false,
        command_plan_bound: false,
        guest_loader_symbols_bound: false,
        guest_device_created: false,
        guest_swapchain_created: false,
        guest_presented_frame: false,
        guest_runtime_execution_claim: false,
        host_smoke_only_claim: false,
        screenshot_only_claim: false,
        release_proof: false,
    }
}

pub fn guest_vulkan_loader_symbol_table_receipt() -> GuestVulkanLoaderSymbolTableReceiptV1 {
    GuestVulkanLoaderSymbolTableReceiptV1 {
        schema: GUEST_VULKAN_LOADER_SYMBOL_TABLE_SCHEMA_V1,
        status: "unavailable",
        symbol_count: 0,
        required_symbol_count: GUEST_VULKAN_REQUIRED_SYMBOLS_V1.len() as u16,
        resolved_required_symbol_count: 0,
        actual_guest_loader_symbols_bound: false,
        loader_symbol_table_declared: false,
        host_only_claim: false,
        screenshot_is_proof: false,
        release_proof: false,
        acceptance_eligible: false,
        blocking_reason: "GUEST_NATIVE_VULKAN_BACKEND_UNIMPLEMENTED",
    }
}

pub fn guest_vulkan_device_bootstrap_receipt() -> GuestVulkanDeviceBootstrapReceiptV1 {
    GuestVulkanDeviceBootstrapReceiptV1 {
        schema: GUEST_VULKAN_DEVICE_BOOTSTRAP_SCHEMA_V1,
        status: "unavailable",
        loader_symbols_bound: false,
        physical_device_count: 0,
        queue_family_count: 0,
        selected_queue_family_index: 0,
        device_handle_nonzero: false,
        actual_guest_vk_device_created: false,
        actual_guest_swapchain_created: false,
        actual_guest_frame_presented: false,
        host_only_claim: false,
        screenshot_is_proof: false,
        primary_native_path_proof: false,
        release_proof: false,
        acceptance_eligible: false,
        blocking_reason: "GUEST_NATIVE_VULKAN_BACKEND_UNIMPLEMENTED",
    }
}

pub fn guest_vulkan_swapchain_present_receipt() -> GuestVulkanSwapchainPresentReceiptV1 {
    GuestVulkanSwapchainPresentReceiptV1 {
        schema: GUEST_VULKAN_SWAPCHAIN_PRESENT_SCHEMA_V1,
        status: "unavailable",
        device_bootstrap_bound: false,
        swapchain_bridge_declared: false,
        present_telemetry_declared: false,
        surface_handle_bound: false,
        swapchain_handle_nonzero: false,
        swapchain_image_count: 0,
        acquired_image_index: 0,
        present_id: 0,
        actual_guest_vk_device_created: false,
        actual_guest_swapchain_created: false,
        actual_guest_frame_presented: false,
        host_only_claim: false,
        screenshot_is_proof: false,
        primary_native_path_proof: false,
        release_proof: false,
        acceptance_eligible: false,
        blocking_reason: "GUEST_NATIVE_VULKAN_BACKEND_UNIMPLEMENTED",
    }
}

pub fn guest_native_vulkan_backend_claim_receipt(
    input: GuestNativeVulkanBackendClaimInputV1,
) -> GuestNativeVulkanBackendClaimReceiptV1 {
    let declaration_bound = input.displayos_guest_backend_declared
        && input.loader_symbol_table_declared
        && input.device_bootstrap_declared
        && input.swapchain_bridge_declared
        && input.present_telemetry_declared
        && input.command_plan_bound;
    // Caller booleans are declarations, not an actual device or submission receipt.
    let execution_overclaim = input.guest_runtime_execution_claim
        || input.guest_loader_symbols_bound
        || input.guest_device_created
        || input.guest_swapchain_created
        || input.guest_presented_frame;
    let blocking_reason = if input.release_proof {
        "GUEST_VULKAN_RELEASE_PROOF_OVERCLAIM"
    } else if input.host_smoke_only_claim {
        "GUEST_VULKAN_HOST_SMOKE_ONLY_CLAIM"
    } else if input.screenshot_only_claim {
        "GUEST_VULKAN_SCREENSHOT_ONLY"
    } else if execution_overclaim {
        "GUEST_VULKAN_RUNTIME_EXECUTION_OVERCLAIM"
    } else {
        "GUEST_NATIVE_VULKAN_BACKEND_UNIMPLEMENTED"
    };
    GuestNativeVulkanBackendClaimReceiptV1 {
        schema: GUEST_NATIVE_VULKAN_BACKEND_CLAIM_SCHEMA_V1,
        status: if execution_overclaim
            || input.release_proof
            || input.host_smoke_only_claim
            || input.screenshot_only_claim
        {
            "fail"
        } else {
            "unavailable"
        },
        backend_primary: RenderBackendKindV1::Vulkan14Dynamic.as_str(),
        backend_fallback: RenderBackendKindV1::CpuFramebuffer.as_str(),
        displayos_guest_backend_declared: input.displayos_guest_backend_declared,
        loader_symbol_table_declared: input.loader_symbol_table_declared,
        device_bootstrap_declared: input.device_bootstrap_declared,
        swapchain_bridge_declared: input.swapchain_bridge_declared,
        present_telemetry_declared: input.present_telemetry_declared,
        command_plan_bound: input.command_plan_bound,
        displayos_guest_path_declared: declaration_bound,
        displayos_guest_runtime_execution_proof: false,
        actual_guest_loader_symbols_bound: false,
        actual_guest_vk_device_created: false,
        actual_guest_swapchain_created: false,
        actual_guest_frame_presented: false,
        guest_runtime_execution_claim: input.guest_runtime_execution_claim,
        host_smoke_only_claim: input.host_smoke_only_claim,
        screenshot_is_proof: false,
        primary_native_path_proof: false,
        release_proof: false,
        release_proof_blocked_until_primary_native_path_proof: true,
        acceptance_eligible: false,
        blocking_reason,
    }
}
