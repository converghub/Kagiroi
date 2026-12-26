#![allow(dead_code)]

use core::mem::{align_of, size_of};

pub const GSP_MAGIC: u32 = 0x3050_5347; // 'GSP0'
pub const GSP_VER_MAJOR: u16 = 0x0000;
pub const GSP_VER_MINOR: u16 = 0x0000;
pub const GSP_ENTRY_SIZE: u32 = 64;

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct GspRingHdr {
    pub magic: u32,
    pub ver_major: u16,
    pub ver_minor: u16,
    pub entry_size: u32,
    pub entry_count: u32,
    pub prod: u32,
    pub cons: u32,
    pub session_epoch: u64,
    pub doorbell_id: u32,
    pub reserved0: u32,
}

#[repr(u32)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GspCmdType {
    Hello = 1,
    OutputDecl = 2,
    SurfaceDecl = 3,
    BufferAttach = 4,
    BufferDetach = 5,
    Commit = 6,
}

#[repr(u32)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GspEvtType {
    HelloAck = 1,
    Caps = 2,
    BufferStatus = 3,
    PresentFb = 4,
    Error = 5,
    Counters = 6,
    PayloadFree = 7,
}

#[repr(u32)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GspPresentMode {
    Mailbox = 1,
    Fifo = 2,
    Immediate = 3,
}

#[repr(u32)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GspDamageKind {
    Tiles = 1,
    Rects = 2,
}

#[repr(u32)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GspAlphaMode {
    None = 0,
    Premult = 1,
    Straight = 2,
}

#[repr(u32)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GspTransform {
    Identity = 0,
    Rot90 = 1,
    Rot180 = 2,
    Rot270 = 3,
    FlipH = 4,
    FlipV = 5,
}

#[repr(u32)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GspPath {
    Direct = 1,
    Composed = 2,
    Overlay = 3,
}

#[repr(u32)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GspCacheOp {
    Flush = 0,
    Invalidate = 1,
    FlushInvalidate = 2,
}

#[repr(C, align(64))]
#[derive(Clone, Copy, Debug, Default)]
pub struct GspCmd64 {
    pub type_: u32,
    pub flags: u32,
    pub seq: u64,
    pub a0: u64,
    pub a1: u64,
    pub a2: u64,
    pub a3: u64,
    pub a4: u64,
    pub reserved0: u64,
}

#[repr(C, align(64))]
#[derive(Clone, Copy, Debug, Default)]
pub struct GspEvt64 {
    pub type_: u32,
    pub flags: u32,
    pub seq: u64,
    pub a0: u64,
    pub a1: u64,
    pub a2: u64,
    pub a3: u64,
    pub a4: u64,
    pub reserved0: u64,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct GspFrameDescHdr {
    pub frame_id: u64,
    pub output_id: u32,
    pub present_mode: u32,
    pub render_item_count: u32,
    pub damage_kind: u32,
    pub damage_bytes: u32,
    pub flags: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct GspRenderItem {
    pub surface_id: u64,
    pub buffer_id: u64,
    pub dst_x: i32,
    pub dst_y: i32,
    pub dst_w: u32,
    pub dst_h: u32,
    pub z: u32,
    pub transform: u32,
    pub alpha_mode: u32,
    pub reserved0: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct GspDamageRect {
    pub x: i32,
    pub y: i32,
    pub w: u32,
    pub h: u32,
}

const _: [(); 64] = [(); size_of::<GspCmd64>()];
const _: [(); 64] = [(); size_of::<GspEvt64>()];
const _: [(); 64] = [(); align_of::<GspCmd64>()];
const _: [(); 64] = [(); align_of::<GspEvt64>()];
const _: [(); 32] = [(); size_of::<GspFrameDescHdr>()];
const _: [(); 16] = [(); size_of::<GspDamageRect>()];

const _: [(); 8] = [(); core::mem::offset_of!(GspCmd64, seq)];
const _: [(); 8] = [(); core::mem::offset_of!(GspEvt64, seq)];
const _: [(); 8] = [(); core::mem::offset_of!(GspFrameDescHdr, output_id)];
