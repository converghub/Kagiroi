use libos_common::cap::Perm;

#[cfg(not(target_arch = "wasm32"))]
pub const PCI_MMIO_BASE: usize = 0x1900_2000_0000;
#[cfg(not(target_arch = "wasm32"))]
pub const VRING_UVA_BASE: usize = 0x1900_0000_0000;
/// storage.request_channel.v1 pages (BOOTREC_STORAGE_CAPS), mapped R|W.
#[cfg(not(target_arch = "wasm32"))]
pub const REQUEST_CHANNEL_UVA_BASE: Option<usize> = Some(0x1900_4000_0000);
#[cfg(target_arch = "wasm32")]
pub const REQUEST_CHANNEL_UVA_BASE: Option<usize> = None;

pub fn vring_map_perm() -> Perm {
    Perm::R | Perm::W
}

pub fn flush_cache_range(_ptr: *const u8, _len: usize) {}
