//! Backend labels used by Dawn. The CPU draws the current desktop.

#[path = "renderer_engine/native_vulkan.rs"]
mod native_vulkan;

pub use native_vulkan::*;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RenderBackendKindV1 {
    CpuFramebuffer,
    Vulkan14Dynamic,
}

impl RenderBackendKindV1 {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::CpuFramebuffer => "cpu_framebuffer",
            Self::Vulkan14Dynamic => "vulkan_1_4_dynamic",
        }
    }
}
