//! An instance-local, page-aligned staging window. A window reserves storage
//! only; it neither grants a capability nor maps memory from another process.
#[repr(C, align(4096))]
pub struct Window<const N: usize>(pub [u8; N]);

// BootInfo is process-local. Browser object capabilities are held by the
// supervisor and are never represented as physical device grants here.
#[repr(C, align(8))]
struct BrowserBootInfo {
    header: abi::bootinfo::ExoAbiHeaderV1,
    features: u64,
    caps: abi::bootinfo::BootRecordHeader,
    end: abi::bootinfo::BootRecordHeader,
}
use abi::bootinfo::{BOOTREC_END, BOOTREC_VERSION_V1, BootRecordHeader, ExoAbiHeaderV1};
use abi::version::*;
const HEADER_LEN: usize = core::mem::size_of::<ExoAbiHeaderV1>() + core::mem::size_of::<u64>();
const _: () = assert!(
    core::mem::offset_of!(BrowserBootInfo, features) == core::mem::size_of::<ExoAbiHeaderV1>()
);
const _: () = assert!(core::mem::offset_of!(BrowserBootInfo, caps) == HEADER_LEN);
static BOOT: BrowserBootInfo = BrowserBootInfo {
    header: ExoAbiHeaderV1 {
        magic: EXO_ABI_MAGIC,
        abi_major: EXO_ABI_MAJOR,
        abi_minor: EXO_ABI_MINOR,
        header_len: HEADER_LEN as u16,
        arch_id: EXO_ABI_ARCH_WASM32,
        endian: EXO_ABI_ENDIAN_LE,
        ptr_width: EXO_ABI_PTR_WIDTH_32,
        callconv: EXO_ABI_CALLCONV_WASM32,
        feature_bits_len: EXO_ABI_FEATURE_WORD_COUNT_V1 as u16,
        reserved0: 0,
        bootinfo_len: core::mem::size_of::<BrowserBootInfo>() as u32,
    },
    features: EXO_ABI_FEATURE_BOOTINFO_TLV,
    caps: BootRecordHeader {
        record_type: abi::bootinfo::BOOTREC_CAP_ARRAY,
        version: BOOTREC_VERSION_V1,
        len: 0,
    },
    end: BootRecordHeader {
        record_type: BOOTREC_END,
        version: BOOTREC_VERSION_V1,
        len: 0,
    },
};

pub fn browser_bootinfo() -> *const u8 {
    core::ptr::addr_of!(BOOT).cast()
}

/// The loader only receives a pointer after the same structural ABI validator
/// used by native consumers has checked the complete, instance-owned record.
#[unsafe(no_mangle)]
pub extern "C" fn browser_process_bootinfo() -> *const u8 {
    let ptr = browser_bootinfo();
    // BOOT is a static aligned BootInfo. Record fields are initialized and
    // the validator reads header padding only as part of its typed header.
    let blob = unsafe { core::slice::from_raw_parts(ptr, core::mem::size_of::<BrowserBootInfo>()) };
    if abi::bootinfo::validate_bootinfo_blob_structure_v1(blob).is_ok() {
        ptr
    } else {
        core::ptr::null()
    }
}

#[repr(C, align(8))]
struct SocketBoot {
    header: ExoAbiHeaderV1,
    features: u64,
    caps: BootRecordHeader,
    pages: [abi::bootinfo::BootCapability; abi::net::NET_XCHAN_V1_PAGES_PER_SLOT],
    end: BootRecordHeader,
}
const NO_PAGE: abi::bootinfo::BootCapability = abi::bootinfo::BootCapability {
    res_id: 0,
    rights: 0,
    mac: 0,
};
static mut SOCKET: SocketBoot = SocketBoot {
    header: ExoAbiHeaderV1 {
        bootinfo_len: core::mem::size_of::<SocketBoot>() as u32,
        ..BOOT.header
    },
    features: BOOT.features,
    caps: BootRecordHeader {
        len: (4 * core::mem::size_of::<abi::bootinfo::BootCapability>()) as u32,
        ..BOOT.caps
    },
    pages: [NO_PAGE; 4],
    end: BOOT.end,
};
/// Staging data alone conveys no authority. The host independently verifies
/// the caller's live capability table on every grant, map and notification.
pub fn net_cap_buffer() -> *mut u8 {
    // Only a raw address is formed; each Worker owns this separate instance.
    unsafe { core::ptr::addr_of_mut!(SOCKET.pages).cast() }
}
pub fn net_bootinfo() -> *const u8 {
    let ptr = core::ptr::addr_of!(SOCKET).cast::<u8>();
    let blob = unsafe { core::slice::from_raw_parts(ptr, core::mem::size_of::<SocketBoot>()) };
    if abi::bootinfo::validate_bootinfo_blob_structure_v1(blob).is_ok() {
        ptr
    } else {
        core::ptr::null()
    }
}
