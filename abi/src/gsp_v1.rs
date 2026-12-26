#![allow(dead_code)]

use core::mem::{align_of, size_of};

pub const GSP_V1_MAGIC: u32 = 0x3150_5347; // 'GSP1'
pub const GSP_V1_VER_MAJOR: u16 = 0x0001;
pub const GSP_V1_VER_MINOR: u16 = 0x0000;
pub const GSP_V1_ENTRY_SIZE: u32 = 64;

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct GspV1RingHdr {
    pub magic: u32,
    pub ver_major: u16,
    pub ver_minor: u16,
    pub entry_size: u32,
    pub entry_count: u32,
    pub prod: u32,
    pub cons: u32,
    pub session_epoch: u64,
    pub doorbell_id: u32,
    pub flags: u32,
}

#[repr(u32)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GspV1CmdType {
    Hello = 1,
    OutputDecl = 2,
    SurfaceDecl = 3,
    BufferAttach = 4,
    BufferDetach = 5,
    Commit = 6,
    TimelineSignal = 7,
}

#[repr(u32)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GspV1EvtType {
    HelloAck = 1,
    Caps = 2,
    BufferStatus = 3,
    PresentFb = 4,
    Error = 5,
    Counters = 6,
    PayloadFree = 7,
    TimelineDone = 8,
}

#[repr(u32)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GspV1PresentMode {
    Mailbox = 1,
    Fifo = 2,
    Immediate = 3,
}

#[repr(u32)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GspV1DamageKind {
    Tiles = 1,
    Rects = 2,
}

#[repr(u32)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GspV1AlphaMode {
    None = 0,
    Premult = 1,
    Straight = 2,
}

#[repr(u32)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GspV1Transform {
    Identity = 0,
    Rot90 = 1,
    Rot180 = 2,
    Rot270 = 3,
    FlipH = 4,
    FlipV = 5,
}

#[repr(u32)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GspV1Path {
    Direct = 1,
    Composed = 2,
    Overlay = 3,
}

#[repr(u32)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GspV1ColorSpace {
    Srgb = 0,
    DisplayP3 = 1,
    Bt2020 = 2,
}

#[repr(u32)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GspV1HdrEotf {
    Sdr = 0,
    Pq = 1,
    Hlg = 2,
}

#[repr(u32)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GspV1DropReason {
    None = 0,
    MailboxReplaced = 1,
    QueueFull = 2,
    BackendFail = 3,
    PayloadInvalid = 4,
    EpochMismatch = 5,
}

#[repr(C, align(64))]
#[derive(Clone, Copy, Debug, Default)]
pub struct GspV1Cmd64 {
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
pub struct GspV1Evt64 {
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
pub struct GspV1FrameDescHdr {
    pub frame_id: u64,
    pub output_id: u32,
    pub present_mode: u32,
    pub render_item_count: u32,
    pub damage_kind: u32,
    pub damage_bytes: u32,
    pub colorspace: u32,
    pub hdr_eotf: u32,
    pub acquire_timeline_id: u64,
    pub acquire_fence_value: u64,
    pub release_timeline_id: u64,
    pub release_fence_value: u64,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct GspV1RenderItem {
    pub surface_id: u64,
    pub buffer_id: u64,
    pub dst_x: i32,
    pub dst_y: i32,
    pub dst_w: u32,
    pub dst_h: u32,
    pub src_x: i32,
    pub src_y: i32,
    pub src_w: u32,
    pub src_h: u32,
    pub z: u32,
    pub transform: u32,
    pub alpha_mode: u32,
    pub opacity_u8: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct GspV1DamageRect {
    pub x: i32,
    pub y: i32,
    pub w: u32,
    pub h: u32,
}

const _: [(); 64] = [(); size_of::<GspV1Cmd64>()];
const _: [(); 64] = [(); size_of::<GspV1Evt64>()];
const _: [(); 64] = [(); align_of::<GspV1Cmd64>()];
const _: [(); 64] = [(); align_of::<GspV1Evt64>()];
const _: [(); 72] = [(); size_of::<GspV1FrameDescHdr>()];
const _: [(); 64] = [(); size_of::<GspV1RenderItem>()];
const _: [(); 16] = [(); size_of::<GspV1DamageRect>()];

const _: [(); 8] = [(); core::mem::offset_of!(GspV1Cmd64, seq)];
const _: [(); 8] = [(); core::mem::offset_of!(GspV1Evt64, seq)];
const _: [(); 8] = [(); core::mem::offset_of!(GspV1FrameDescHdr, output_id)];
