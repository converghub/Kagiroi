//! Graphics-only runtime facts appended to an existing held frame. This wire
//! is a libOS diagnostic contract, not a Kernel ABI or acceptance authority.
use sha2::{Digest, Sha256};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ClearReadbackV1 {
    pub lifecycle_generation: u64,
    pub context_id: u32,
    pub resource_id: u32,
    pub clear_fence: u64,
    pub clear_used_idx: u16,
    pub readback_fence: u64,
    pub readback_used_idx: u16,
    pub pixel_bgra_digest: [u8; 32],
}
impl ClearReadbackV1 {
    pub const BYTES: usize = 96;
    pub fn valid(&self) -> bool {
        let mut pixels = [0u8; 256];
        for pixel in pixels.chunks_exact_mut(4) {
            pixel.copy_from_slice(&[0, 0, 255, 255]);
        }
        self.lifecycle_generation != 0
            && self.context_id == 1
            && self.resource_id == 2
            && self.clear_fence != 0
            && self.clear_fence.checked_add(1) == Some(self.readback_fence)
            && self.clear_used_idx.wrapping_add(1) == self.readback_used_idx
            && self.pixel_bgra_digest == <[u8; 32]>::from(Sha256::digest(pixels))
    }
    pub fn encode(self) -> [u8; Self::BYTES] {
        let mut bytes = [0; Self::BYTES];
        bytes[0..2].copy_from_slice(&1u16.to_le_bytes());
        bytes[2..4].copy_from_slice(&(Self::BYTES as u16).to_le_bytes());
        bytes[8..16].copy_from_slice(&self.lifecycle_generation.to_le_bytes());
        bytes[16..20].copy_from_slice(&self.context_id.to_le_bytes());
        bytes[20..24].copy_from_slice(&self.resource_id.to_le_bytes());
        bytes[24..32].copy_from_slice(&self.clear_fence.to_le_bytes());
        bytes[32..40].copy_from_slice(&self.readback_fence.to_le_bytes());
        bytes[40..42].copy_from_slice(&self.clear_used_idx.to_le_bytes());
        bytes[42..44].copy_from_slice(&self.readback_used_idx.to_le_bytes());
        bytes[48..80].copy_from_slice(&self.pixel_bgra_digest);
        bytes
    }
    pub fn decode(bytes: &[u8]) -> Option<Self> {
        if bytes.len() != Self::BYTES
            || bytes[0..2] != 1u16.to_le_bytes()
            || bytes[2..4] != (Self::BYTES as u16).to_le_bytes()
            || bytes[4..8] != [0; 4]
            || bytes[44..48] != [0; 4]
            || bytes[80..96] != [0; 16]
        {
            return None;
        }
        let value = Self {
            lifecycle_generation: u64::from_le_bytes(bytes[8..16].try_into().ok()?),
            context_id: u32::from_le_bytes(bytes[16..20].try_into().ok()?),
            resource_id: u32::from_le_bytes(bytes[20..24].try_into().ok()?),
            clear_fence: u64::from_le_bytes(bytes[24..32].try_into().ok()?),
            readback_fence: u64::from_le_bytes(bytes[32..40].try_into().ok()?),
            clear_used_idx: u16::from_le_bytes(bytes[40..42].try_into().ok()?),
            readback_used_idx: u16::from_le_bytes(bytes[42..44].try_into().ok()?),
            pixel_bgra_digest: bytes[48..80].try_into().ok()?,
        };
        value.valid().then_some(value)
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DisplayConfigurationReceiptV1 {
    pub generation_before: u8,
    pub generation_after: u8,
    pub event_count: u32,
    pub endpoint: u32,
    pub num_scanouts: u32,
    pub num_capsets: u32,
    pub events_before: u32,
    pub clear_mask: u32,
    pub events_after: u32,
    pub width: u32,
    pub height: u32,
    pub stride_bytes: u32,
    pub irq_delivery: u64,
}
impl DisplayConfigurationReceiptV1 {
    pub const BYTES: usize = 64;
    pub fn valid(self) -> bool {
        self.generation_before == self.generation_after
            && self.event_count != 0
            && (1..=16).contains(&self.num_scanouts)
            && self.num_capsets <= 16
            && self.events_before == 1
            && self.clear_mask == 1
            && self.events_after == 0
            && self.width != 0
            && self.height != 0
            && self.stride_bytes % 4 == 0
            && self
                .width
                .checked_mul(4)
                .is_some_and(|row| row <= self.stride_bytes)
            && self.irq_delivery != 0
    }
    pub fn encode(self) -> [u8; Self::BYTES] {
        let mut bytes = [0; Self::BYTES];
        bytes[..2].copy_from_slice(&1u16.to_le_bytes());
        bytes[2..4].copy_from_slice(&(Self::BYTES as u16).to_le_bytes());
        bytes[8] = self.generation_before;
        bytes[9] = self.generation_after;
        for (i, value) in [
            self.event_count,
            self.endpoint,
            self.num_scanouts,
            self.num_capsets,
            self.events_before,
            self.clear_mask,
            self.events_after,
            self.width,
            self.height,
            self.stride_bytes,
        ]
        .into_iter()
        .enumerate()
        {
            bytes[12 + i * 4..16 + i * 4].copy_from_slice(&value.to_le_bytes());
        }
        bytes[52..60].copy_from_slice(&self.irq_delivery.to_le_bytes());
        bytes
    }
    pub fn decode(bytes: &[u8]) -> Option<Self> {
        if bytes.len() != Self::BYTES
            || bytes[..2] != 1u16.to_le_bytes()
            || bytes[2..4] != (Self::BYTES as u16).to_le_bytes()
            || bytes[4..8] != [0; 4]
            || bytes[10..12] != [0; 2]
            || bytes[60..] != [0; 4]
        {
            return None;
        }
        let word = |at| u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap());
        let value = Self {
            generation_before: bytes[8],
            generation_after: bytes[9],
            event_count: word(12),
            endpoint: word(16),
            num_scanouts: word(20),
            num_capsets: word(24),
            events_before: word(28),
            clear_mask: word(32),
            events_after: word(36),
            width: word(40),
            height: word(44),
            stride_bytes: word(48),
            irq_delivery: u64::from_le_bytes(bytes[52..60].try_into().ok()?),
        };
        value.valid().then_some(value)
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u32)]
pub enum IrqFailureCauseV1 {
    UnexpectedIsr = 34,
    ConfigurationChanged = 35,
    UsedAmbiguous = 36,
    UsedRegressed = 37,
    ParticipantUnknown = 38,
    ObservationPhase = 39,
    ObservationIdentity = 40,
    ObservationLine = 41,
    ConfigurationGeneration = 42,
    ConfigurationCounts = 43,
    ConfigurationEvent = 44,
    ConfigurationClear = 45,
    ConfigurationBinding = 46,
}
impl IrqFailureCauseV1 {
    pub fn from_code(code: u32) -> Option<Self> {
        Some(match code {
            34 => Self::UnexpectedIsr,
            35 => Self::ConfigurationChanged,
            36 => Self::UsedAmbiguous,
            37 => Self::UsedRegressed,
            38 => Self::ParticipantUnknown,
            39 => Self::ObservationPhase,
            40 => Self::ObservationIdentity,
            41 => Self::ObservationLine,
            42 => Self::ConfigurationGeneration,
            43 => Self::ConfigurationCounts,
            44 => Self::ConfigurationEvent,
            45 => Self::ConfigurationClear,
            46 => Self::ConfigurationBinding,
            _ => return None,
        })
    }
    pub fn error(self) -> &'static str {
        match self {
            Self::UnexpectedIsr => "graphics_irq_unexpected_isr_bits",
            Self::ConfigurationChanged => "graphics_irq_configuration_changed",
            Self::UsedAmbiguous => "graphics_irq_used_ambiguous",
            Self::UsedRegressed => "graphics_irq_used_regressed",
            Self::ParticipantUnknown => "graphics_irq_participant_unknown",
            Self::ObservationPhase => "graphics_irq_observation_phase_unknown",
            Self::ObservationIdentity => "graphics_irq_observation_identity_mismatch",
            Self::ObservationLine => "graphics_irq_observation_line_mismatch",
            Self::ConfigurationGeneration => "graphics_config_generation_changed",
            Self::ConfigurationCounts => "graphics_config_counts_changed",
            Self::ConfigurationEvent => "graphics_config_event_unknown",
            Self::ConfigurationClear => "graphics_config_clear_unknown",
            Self::ConfigurationBinding => "graphics_config_binding_unknown",
        }
    }
}

/// First failed IRQ predicate and only the reads performed by that operation.
/// Phase is the fixed Fresh/Preparing/Active/Closing/Released/Unknown ordinal.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct IrqFailureObservationV1 {
    pub cause: IrqFailureCauseV1,
    pub phase: u8,
    pub isr_observed: Option<u8>,
    pub used_samples: Option<[u16; 3]>, // previous cursor, first read, second read
}
impl IrqFailureObservationV1 {
    pub const BYTES: usize = 24;
    pub fn valid(self) -> bool {
        if self.phase > 5 {
            return false;
        }
        use IrqFailureCauseV1 as C;
        match (self.cause, self.isr_observed, self.used_samples) {
            (C::UnexpectedIsr, Some(isr), Some(_)) => self.phase == 2 && isr & !3 != 0,
            (C::ConfigurationChanged, Some(isr), Some(_)) => {
                self.phase == 2 && isr & !3 == 0 && isr & 2 != 0
            }
            (
                C::ConfigurationGeneration
                | C::ConfigurationCounts
                | C::ConfigurationEvent
                | C::ConfigurationClear
                | C::ConfigurationBinding,
                Some(isr),
                Some(_),
            ) => self.phase == 2 && isr & !3 == 0 && isr & 2 != 0,
            (C::UsedAmbiguous, Some(isr), Some([previous, before, after])) => {
                self.phase == 2
                    && isr & !3 == 0
                    && (before.wrapping_sub(previous) >= 0x8000
                        || after.wrapping_sub(previous) >= 0x8000)
            }
            (C::UsedRegressed, Some(isr), Some([previous, before, after])) => {
                let a = before.wrapping_sub(previous);
                let b = after.wrapping_sub(previous);
                self.phase == 2 && isr & !3 == 0 && a < 0x8000 && b < 0x8000 && b < a
            }
            (
                C::ParticipantUnknown
                | C::ObservationPhase
                | C::ObservationIdentity
                | C::ObservationLine,
                None,
                None,
            ) => true,
            _ => false,
        }
    }
    pub fn encode(self) -> [u8; Self::BYTES] {
        let mut bytes = [0; Self::BYTES];
        bytes[..2].copy_from_slice(&1u16.to_le_bytes());
        bytes[2..4].copy_from_slice(&(Self::BYTES as u16).to_le_bytes());
        bytes[4..8].copy_from_slice(&(self.cause as u32).to_le_bytes());
        bytes[8] = self.phase;
        bytes[9] = self.isr_observed.unwrap_or(0);
        let flags =
            u16::from(self.isr_observed.is_some()) | (u16::from(self.used_samples.is_some()) << 1);
        bytes[10..12].copy_from_slice(&flags.to_le_bytes());
        if let Some(samples) = self.used_samples {
            for (i, sample) in samples.into_iter().enumerate() {
                bytes[12 + i * 2..14 + i * 2].copy_from_slice(&sample.to_le_bytes());
            }
        }
        bytes
    }
    pub fn decode(bytes: &[u8]) -> Option<Self> {
        if bytes.len() != Self::BYTES
            || bytes[..2] != 1u16.to_le_bytes()
            || bytes[2..4] != (Self::BYTES as u16).to_le_bytes()
            || bytes[18..] != [0; 6]
        {
            return None;
        }
        let flags = u16::from_le_bytes(bytes[10..12].try_into().ok()?);
        if flags & !3 != 0
            || (flags & 1 == 0 && bytes[9] != 0)
            || (flags & 2 == 0 && bytes[12..18] != [0; 6])
        {
            return None;
        }
        let value = Self {
            cause: IrqFailureCauseV1::from_code(u32::from_le_bytes(bytes[4..8].try_into().ok()?))?,
            phase: bytes[8],
            isr_observed: (flags & 1 != 0).then_some(bytes[9]),
            used_samples: if flags & 2 != 0 {
                Some([
                    u16::from_le_bytes(bytes[12..14].try_into().ok()?),
                    u16::from_le_bytes(bytes[14..16].try_into().ok()?),
                    u16::from_le_bytes(bytes[16..18].try_into().ok()?),
                ])
            } else {
                None
            },
        };
        value.valid().then_some(value)
    }
}

/// Actual one-shot launch failure retained by the GTK owner. The response is
/// untrusted outcome data, not a successful child/surface witness.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GtkLaunchFailureV1 {
    pub cause: u32,
    pub request_seq: u64,
    pub request_trace: u64,
    pub response: Option<abi::spawn::SpawnResponseV2>,
}
impl GtkLaunchFailureV1 {
    pub const BYTES: usize = 64;
    pub fn cause_label(cause: u32) -> Option<&'static str> {
        Some(match cause {
            1 => "clock_overflow",
            2 => "preparation",
            3 => "invalid_identity",
            4 => "enqueue_unknown",
            5 => "publication_identity",
            6 => "publication_replay",
            7 => "response_shape",
            8 => "response_identity",
            9 => "response_outcome",
            10 => "response_pid",
            11 => "response_replay",
            12 => "deadline",
            13 => "orphan_response",
            14 => "surface_deadline",
            15 => "surface_copy",
            16 => "surface_gone",
            17 => "surface_identity",
            18 => "seat_transport",
            _ => return None,
        })
    }
    pub fn valid(&self) -> bool {
        Self::cause_label(self.cause).is_some()
            && ((self.request_seq == 0 && self.request_trace == 0)
                || (self.request_seq != 0
                    && self.request_trace != 0
                    && self.request_trace & !abi::spawn::SPAWN_TRACE_ID_VALUE_MASK == 0))
            && self
                .response
                .is_none_or(|v| v.req_seq == self.request_seq && self.request_seq != 0)
            && (!matches!(self.cause, 9 | 10) || self.response.is_some())
    }
    pub fn encode(self) -> [u8; Self::BYTES] {
        let mut b = [0; Self::BYTES];
        b[..2].copy_from_slice(&1u16.to_le_bytes());
        b[2..4].copy_from_slice(&(Self::BYTES as u16).to_le_bytes());
        b[4..8].copy_from_slice(&self.cause.to_le_bytes());
        b[8..16].copy_from_slice(&self.request_seq.to_le_bytes());
        b[16..24].copy_from_slice(&self.request_trace.to_le_bytes());
        b[24..28].copy_from_slice(&u32::from(self.response.is_some()).to_le_bytes());
        if let Some(v) = self.response {
            b[32..40].copy_from_slice(&v.req_seq.to_le_bytes());
            for (i, value) in [v.status, v.reason, v.pid, v.cap_count]
                .into_iter()
                .enumerate()
            {
                b[40 + i * 4..44 + i * 4].copy_from_slice(&value.to_le_bytes());
            }
        }
        b
    }
    pub fn decode(b: &[u8]) -> Option<Self> {
        if b.len() != Self::BYTES
            || b[..2] != 1u16.to_le_bytes()
            || b[2..4] != (Self::BYTES as u16).to_le_bytes()
            || b[28..32] != [0; 4]
            || b[56..] != [0; 8]
        {
            return None;
        }
        let word = |at| u32::from_le_bytes(b[at..at + 4].try_into().unwrap());
        let wide = |at| u64::from_le_bytes(b[at..at + 8].try_into().unwrap());
        let response = match word(24) {
            0 if b[32..56] == [0; 24] => None,
            1 => Some(abi::spawn::SpawnResponseV2 {
                req_seq: wide(32),
                status: word(40),
                reason: word(44),
                pid: word(48),
                cap_count: word(52),
            }),
            _ => return None,
        };
        let value = Self {
            cause: word(4),
            request_seq: wide(8),
            request_trace: wide(16),
            response,
        };
        value.valid().then_some(value)
    }
}

pub const FAILURE_VERSION: u16 = 20;
const INTERACTION_FAILURE_VERSION: u16 = 22;
const INPUT_FAILURE153_FLAG: u32 = 8192;
/// Alternative tail holding `input_parent_close::ParentCloseFailureV1`.
/// Older decoders reject this bit; it never reinterprets another tail.
const PARENT_CLOSE_FAILURE_FLAG: u32 = 16384;
/// Every flag that selects a use of the 640-byte alternative tail.
const ALTERNATIVE_TAIL_FLAGS: u32 =
    64 | 128 | 256 | 512 | 1024 | 2048 | 4096 | INPUT_FAILURE153_FLAG | PARENT_CLOSE_FAILURE_FLAG;
pub const FAILURE_WAIT_GUARD_OFFSET: usize = crate::input_target_window::Failure::BYTES
    + 16
    + ClearReadbackV1::BYTES
    + IrqFailureObservationV1::BYTES
    + GtkLaunchFailureV1::BYTES
    + crate::mac_graphics_dbus_probe::Snapshot::BYTES;
pub const FAILURE_KEYMAP_LIFECYCLE_OFFSET: usize =
    FAILURE_WAIT_GUARD_OFFSET + crate::mac_graphics_gtk_surface::GtkWaitGuardV1::BYTES;
pub const FAILURE_ACTIVATION_OFFSET: usize =
    FAILURE_KEYMAP_LIFECYCLE_OFFSET + crate::mac_graphics_keymap::LifecycleV1::BYTES;
pub const FAILURE_BEGIN_OFFSET: usize =
    FAILURE_ACTIVATION_OFFSET + abi::initial_image_activation::FailureObservationV1::BYTES;
pub const FAILURE_BYTES: usize =
    FAILURE_BEGIN_OFFSET + crate::mac_graphics_begin_observation::BeginObservationV1::BYTES;
/// The existing 640-byte alternative diagnostic tail has 208 unused bytes
/// after startup/progress/lifetime. The control snapshot uses 160 of those.
pub const FAILURE_KEYMAP_CONTROL_OFFSET: usize = FAILURE_BEGIN_OFFSET
    + crate::mac_graphics_startup::BYTES
    + crate::mac_graphics_gtk_progress::BYTES
    + crate::mac_graphics_gtk_lifecycle::LifecycleV1::BYTES;
const _: () = assert!(
    FAILURE_KEYMAP_CONTROL_OFFSET + crate::mac_graphics_keymap::control::ProgressV1::BYTES
        <= FAILURE_BYTES
);
const _: () = assert!(FAILURE_BYTES <= crate::input_target_window::MAX_PAYLOAD);
const _: () = assert!(FAILURE_BYTES - FAILURE_BEGIN_OFFSET == crate::input_failure153::BYTES);
const FAILURE_DBUS_OFFSET: usize =
    FAILURE_WAIT_GUARD_OFFSET - crate::mac_graphics_dbus_probe::Snapshot::BYTES;
const FAILURE_GTK_OFFSET: usize = FAILURE_DBUS_OFFSET - GtkLaunchFailureV1::BYTES;
pub fn render_stage_label(stage: u32) -> Option<&'static str> {
    Some(match stage {
        0 => "outside_render",
        1 => "actor_snapshot",
        2 => "renderer_prepare",
        3 => "required_clear_receipt",
        4 => "surface_composition",
        5 => "held_frame_capture",
        6 => "frame_contract",
        7 => "graphics_frame_envelope",
        8 => "frame_publication",
        9 => "composition_record_ack",
        10 => "composition_command_cleanup",
        11 => "gpu_physical_shutdown",
        12 => "composition_closed_receipt",
        13 => "composition_close_binding",
        14 => "input_stop",
        15 => "input_stopped_record",
        16 => "parent_close",
        265 => "composition_record_ack_device_error",
        266 => "composition_command_cleanup_device_error",
        267 => "gpu_close_backing_cpu_unmap_syscall",
        268 => "gpu_close_config_cpu_unmap_syscall",
        _ => return None,
    })
}
/// Two existing FAILED words retain the actual service boundary and returned
/// error. Device-return stages use the reason word as the complete raw u32;
/// it is never truncated or interpreted as a successful queue terminal.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CloseFailureV1 {
    pub stage: u32,
    pub reason: u32,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CpuMappingUnmapKindV1 {
    Backing,
    Config,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CpuMappingUnmapErrnoV1 {
    pub mapping: CpuMappingUnmapKindV1,
    pub raw_return: i32,
}
impl CpuMappingUnmapErrnoV1 {
    pub fn errno(self) -> u32 {
        self.raw_return.unsigned_abs()
    }
}
impl CloseFailureV1 {
    pub const fn new(stage: u32, reason: u32) -> Self {
        Self { stage, reason }
    }
    pub const fn device(stage: u32, response: u32) -> Self {
        Self {
            stage: stage + 256,
            reason: response,
        }
    }
    /// Only the canonical negative Linux errno range fits this typed word.
    /// A nonnegative syscall result remains success in the syscall wrapper.
    pub fn cpu_unmap_errno(mapping: CpuMappingUnmapKindV1, raw_return: isize) -> Option<Self> {
        if !(-4095..=-1).contains(&raw_return) {
            return None;
        }
        Some(Self {
            stage: match mapping {
                CpuMappingUnmapKindV1::Backing => 267,
                CpuMappingUnmapKindV1::Config => 268,
            },
            reason: raw_return as i32 as u32,
        })
    }
}
pub fn cpu_mapping_unmap_errno(stage: u32, reason: u32) -> Option<CpuMappingUnmapErrnoV1> {
    let mapping = match stage {
        267 => CpuMappingUnmapKindV1::Backing,
        268 => CpuMappingUnmapKindV1::Config,
        _ => return None,
    };
    let raw_return = reason as i32;
    (-4095..=-1)
        .contains(&raw_return)
        .then_some(CpuMappingUnmapErrnoV1 {
            mapping,
            raw_return,
        })
}
pub fn close_failure_reason_label(stage: u32, reason: u32) -> Option<&'static str> {
    if stage == crate::input_parent_close::STAGE {
        return crate::input_parent_close::SiteV1::from_code(reason).map(|site| site.label());
    }
    if matches!(stage, 265 | 266) {
        return Some("virgl_device_response");
    }
    if let Some(status) = cpu_mapping_unmap_errno(stage, reason) {
        return Some(match status.mapping {
            CpuMappingUnmapKindV1::Backing => "gpu_close_backing_mapping_syscall_errno",
            CpuMappingUnmapKindV1::Config => "gpu_close_config_mapping_syscall_errno",
        });
    }
    Some(match (stage, reason) {
        (9 | 10, 200) => "virgl_feature",
        (9 | 10, 201) => "virgl_capset",
        (9 | 10, 202) => "virgl_geometry",
        (9 | 10, 203) => "virgl_backing",
        (9 | 10, 204) => "virgl_identity",
        (9 | 10, 205) => "virgl_order",
        (9 | 10, 206) => "virgl_fence",
        (9 | 10, 207) => "virgl_generation",
        (9 | 10, 208) => "virgl_staging",
        (9 | 10, 209) => "virgl_request",
        (9 | 10, 210) => "virgl_response",
        (9 | 10, 212) => "virgl_digest",
        (9 | 10, 213) => "virgl_payload",
        (9, 220) => "composition_ack_binding",
        (10, 221) => "composition_cleanup_actor_phase",
        (11, 300) => "gpu_close_admission_owner_lost",
        (11, 301) => "gpu_close_controlq_custody_missing",
        (11, 302) => "gpu_close_queue_disable_readback",
        (11, 303) => "gpu_close_device_reset_readback",
        (11, 304) => "gpu_close_bus_master_off",
        (11, 305) => "gpu_close_interrupt_retire",
        (11, 306) => "gpu_close_backing_dma_unregister",
        (11, 307) => "gpu_close_backing_mapping_unmap",
        (11, 308) => "gpu_close_config_mapping_unmap",
        (11, 309) => "gpu_close_publication_invariant",
        (11, 310) => "gpu_close_slot_unavailable",
        (11, 311) => "gpu_close_publication_owner_changed",
        (11, 312) => "gpu_close_backing_mapping_not_confirmed",
        (11, 313) => "gpu_close_backing_mapping_empty_range",
        (11, 314) => "gpu_close_config_mapping_not_confirmed",
        (11, 315) => "gpu_close_config_mapping_empty_range",
        (11, 316) => "gpu_close_backing_mapping_failure_status_unrepresentable",
        (11, 317) => "gpu_close_config_mapping_failure_status_unrepresentable",
        (12, 320) => "composition_closed_receipt_missing",
        (13, 321) => "composition_closed_binding_invalid",
        (14, 400) => "input_stop_not_applicable",
        (14, 401) => "input_stop_preparation_unresolved",
        (14, 402) => "input_stop_not_ready",
        (14, 403) => "input_stop_invalid_owners",
        (14, 404) => "input_stop_replay",
        (14, 405) => "input_stop_incomplete_slot0",
        (14, 406) => "input_stop_incomplete_slot1",
        (14, 407) => "input_stop_irq_mask_failed",
        (14, 408) => "input_stop_unmap_failed_slot0",
        (14, 409) => "input_stop_unmap_failed_slot1",
        (14, 410) => "input_stop_unrepresentable_slot",
        (15, 420) => "input_stopped_receipt_invalid",
        (15, 421) => "input_stopped_publication_failed",
        _ => return None,
    })
}
pub fn failure_reason_label(stage: u32, reason: u32) -> Option<&'static str> {
    if (9..=crate::input_parent_close::STAGE).contains(&stage) && reason == 0 {
        return Some("close_reason_unobserved");
    }
    close_failure_reason_label(stage, reason).or_else(|| capture_reason_label(reason))
}
/// The fixed composition service retains its first failed operation. These
/// diagnostic codes neither certify a submitted command nor grant a retry.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u32)]
pub enum CompositionFailureV1 {
    SourceSnapshot = 100,
    PixelOracle = 101,
    ClearReceipt = 102,
    BeginSession = 103,
    FrameSubmission = 104,
    FrameDomain = 105,
    HeldReadback = 106,
    PixelMismatch = 107,
    CommandReceipt = 108,
    FrameBinding = 109,
    ActorBinding = 110,
    PresentationAccounting = 111,
    RecordBinding = 112,
    RecordPublication = 113,
    ReceiptState = 114,
}
impl CompositionFailureV1 {
    pub fn from_code(code: u32) -> Option<Self> {
        Some(match code {
            100 => Self::SourceSnapshot,
            101 => Self::PixelOracle,
            102 => Self::ClearReceipt,
            103 => Self::BeginSession,
            104 => Self::FrameSubmission,
            105 => Self::FrameDomain,
            106 => Self::HeldReadback,
            107 => Self::PixelMismatch,
            108 => Self::CommandReceipt,
            109 => Self::FrameBinding,
            110 => Self::ActorBinding,
            111 => Self::PresentationAccounting,
            112 => Self::RecordBinding,
            113 => Self::RecordPublication,
            114 => Self::ReceiptState,
            _ => return None,
        })
    }
    pub fn label(self) -> &'static str {
        match self {
            Self::SourceSnapshot => "composition_source_snapshot",
            Self::PixelOracle => "composition_pixel_oracle",
            Self::ClearReceipt => "composition_clear_receipt",
            Self::BeginSession => "composition_begin_session",
            Self::FrameSubmission => "composition_frame_submission",
            Self::FrameDomain => "composition_frame_domain",
            Self::HeldReadback => "composition_held_readback",
            Self::PixelMismatch => "composition_pixel_mismatch",
            Self::CommandReceipt => "composition_command_receipt",
            Self::FrameBinding => "composition_frame_binding",
            Self::ActorBinding => "composition_actor_binding",
            Self::PresentationAccounting => "composition_presentation_accounting",
            Self::RecordBinding => "composition_record_binding",
            Self::RecordPublication => "composition_record_publication",
            Self::ReceiptState => "composition_receipt_state",
        }
    }
}
fn capture_reason_matches_stage(stage: u32, reason: u32) -> bool {
    if close_failure_reason_label(stage, reason).is_some() {
        return true;
    }
    if reason == 0 {
        return !matches!(stage, 265 | 266 | 267 | 268);
    }
    if CompositionFailureV1::from_code(reason).is_some() {
        return stage == 4;
    }
    stage == 5 && IrqFailureCauseV1::from_code(reason).is_some()
}
fn composition_reason_has_source(
    stage: u32,
    reason: u32,
    wait: crate::mac_graphics_gtk_surface::GtkWaitGuardV1,
) -> bool {
    (stage < 9 && CompositionFailureV1::from_code(reason).is_none())
        || (wait.valid()
            && wait.query_state
                != crate::mac_graphics_gtk_surface::GtkWaitQueryStateV1::NotApplicable)
}
/// Labels for the reasons a producer can still report: composition failures
/// (stage 4) and the graphics IRQ causes that carry their first-failure facts
/// (stage 5). The retired held-frame capture codes are not decoded.
fn capture_reason_label(code: u32) -> Option<&'static str> {
    if code == 0 {
        return Some("not_capture_failure");
    }
    if let Some(cause) = CompositionFailureV1::from_code(code) {
        return Some(cause.label());
    }
    IrqFailureCauseV1::from_code(code).map(IrqFailureCauseV1::error)
}
pub fn encode_failure(
    failure: crate::input_target_window::Failure,
    stage: u32,
    capture_reason: u32,
    clear: Option<ClearReadbackV1>,
    irq_failure: Option<IrqFailureObservationV1>,
    gtk_launch_failure: Option<GtkLaunchFailureV1>,
    dbus: Option<crate::mac_graphics_dbus_probe::Snapshot>,
    gtk_wait_guard: crate::mac_graphics_gtk_surface::GtkWaitGuardV1,
    keymap_lifecycle: Option<crate::mac_graphics_keymap::LifecycleV1>,
    activation: Option<abi::initial_image_activation::FailureObservationV1>,
) -> Option<[u8; FAILURE_BYTES]> {
    encode_failure_selected(
        false,
        failure,
        stage,
        capture_reason,
        clear,
        irq_failure,
        gtk_launch_failure,
        dbus,
        gtk_wait_guard,
        keymap_lifecycle,
        activation,
    )
}
pub fn encode_interaction_failure(
    failure: crate::input_target_window::Failure,
    stage: u32,
    capture_reason: u32,
    clear: Option<ClearReadbackV1>,
    irq_failure: Option<IrqFailureObservationV1>,
    gtk_launch_failure: Option<GtkLaunchFailureV1>,
    dbus: Option<crate::mac_graphics_dbus_probe::Snapshot>,
    gtk_wait_guard: crate::mac_graphics_gtk_surface::GtkWaitGuardV1,
    keymap_lifecycle: Option<crate::mac_graphics_keymap::LifecycleV1>,
    activation: Option<abi::initial_image_activation::FailureObservationV1>,
) -> Option<[u8; FAILURE_BYTES]> {
    encode_failure_selected(
        true,
        failure,
        stage,
        capture_reason,
        clear,
        irq_failure,
        gtk_launch_failure,
        dbus,
        gtk_wait_guard,
        keymap_lifecycle,
        activation,
    )
}
fn encode_failure_selected(
    interaction: bool,
    failure: crate::input_target_window::Failure,
    stage: u32,
    capture_reason: u32,
    clear: Option<ClearReadbackV1>,
    irq_failure: Option<IrqFailureObservationV1>,
    gtk_launch_failure: Option<GtkLaunchFailureV1>,
    dbus: Option<crate::mac_graphics_dbus_probe::Snapshot>,
    gtk_wait_guard: crate::mac_graphics_gtk_surface::GtkWaitGuardV1,
    keymap_lifecycle: Option<crate::mac_graphics_keymap::LifecycleV1>,
    activation: Option<abi::initial_image_activation::FailureObservationV1>,
) -> Option<[u8; FAILURE_BYTES]> {
    if !(if interaction {
        failure.valid_interaction()
    } else {
        failure.valid()
    }) || render_stage_label(stage).is_none()
        || failure_reason_label(stage, capture_reason).is_none()
        || !capture_reason_matches_stage(stage, capture_reason)
        || !composition_reason_has_source(stage, capture_reason, gtk_wait_guard)
        || clear.is_some_and(|v| !v.valid())
        || irq_failure.is_some_and(|v| !v.valid() || stage != 5 || capture_reason != v.cause as u32)
        || (stage == 5 && IrqFailureCauseV1::from_code(capture_reason).is_some())
            != irq_failure.is_some()
        || gtk_launch_failure.is_some_and(|v| {
            !v.valid()
                || (!matches!(stage, 0 | 4))
                || (stage == 0 && clear.is_some())
                || (stage == 4 && v.cause < 14)
        })
        || dbus.is_some_and(|v| !dbus_matches_source(v, gtk_launch_failure, gtk_wait_guard))
        || !wait_matches_launch(gtk_wait_guard, gtk_launch_failure)
        || keymap_lifecycle.is_some_and(|v| {
            !lifecycle_matches_failure(v, &failure.scope, gtk_wait_guard, gtk_launch_failure)
        })
        || activation.is_some_and(|v| !activation_matches_launch(&v, stage, gtk_launch_failure))
    {
        return None;
    }
    let mut bytes = [0; FAILURE_BYTES];
    let base = crate::input_target_window::Failure::BYTES;
    bytes[..base].copy_from_slice(&failure.encode());
    bytes[base..base + 2].copy_from_slice(
        &(if interaction {
            INTERACTION_FAILURE_VERSION
        } else {
            FAILURE_VERSION
        })
        .to_le_bytes(),
    );
    bytes[base + 2..base + 4].copy_from_slice(&(FAILURE_BYTES as u16).to_le_bytes());
    bytes[base + 4..base + 8].copy_from_slice(&stage.to_le_bytes());
    let flags = u32::from(clear.is_some())
        | (u32::from(irq_failure.is_some()) << 1)
        | (u32::from(gtk_launch_failure.is_some()) << 2)
        | (u32::from(dbus.is_some()) << 3)
        | (u32::from(keymap_lifecycle.is_some()) << 4)
        | (u32::from(activation.is_some()) << 5);
    bytes[base + 8..base + 12].copy_from_slice(&flags.to_le_bytes());
    bytes[base + 12..base + 16].copy_from_slice(&capture_reason.to_le_bytes());
    if let Some(clear) = clear {
        bytes[base + 16..base + 16 + ClearReadbackV1::BYTES].copy_from_slice(&clear.encode());
    }
    if let Some(irq_failure) = irq_failure {
        bytes[base + 16 + ClearReadbackV1::BYTES
            ..base + 16 + ClearReadbackV1::BYTES + IrqFailureObservationV1::BYTES]
            .copy_from_slice(&irq_failure.encode());
    }
    if let Some(gtk_launch_failure) = gtk_launch_failure {
        bytes[FAILURE_GTK_OFFSET..FAILURE_DBUS_OFFSET]
            .copy_from_slice(&gtk_launch_failure.encode());
    }
    if let Some(dbus) = dbus {
        bytes[FAILURE_DBUS_OFFSET..FAILURE_WAIT_GUARD_OFFSET].copy_from_slice(&dbus.encode());
    }
    bytes[FAILURE_WAIT_GUARD_OFFSET..FAILURE_KEYMAP_LIFECYCLE_OFFSET]
        .copy_from_slice(&gtk_wait_guard.encode()?);
    if let Some(lifecycle) = keymap_lifecycle {
        bytes[FAILURE_KEYMAP_LIFECYCLE_OFFSET..FAILURE_ACTIVATION_OFFSET]
            .copy_from_slice(&lifecycle.encode()?);
    }
    if let Some(activation) = activation {
        bytes[FAILURE_ACTIVATION_OFFSET..FAILURE_BEGIN_OFFSET]
            .copy_from_slice(&activation.encode()?);
    }
    Some(bytes)
}
/// Attach only the actual begin failure retained by the service. This creates
/// no new publication, and leaves the existing PID/scope/clear bindings intact.
pub fn attach_begin_observation(
    mut bytes: [u8; FAILURE_BYTES],
    observation: crate::mac_graphics_begin_observation::BeginObservationV1,
) -> Option<[u8; FAILURE_BYTES]> {
    decode_selected_failure(&bytes)?;
    if decode_begin_tail(&bytes)?.is_some() {
        return None;
    }
    let base = crate::input_target_window::Failure::BYTES;
    let flags = u32::from_le_bytes(bytes[base + 8..base + 12].try_into().ok()?);
    bytes[base + 8..base + 12].copy_from_slice(&(flags | 64).to_le_bytes());
    bytes[FAILURE_BEGIN_OFFSET..].copy_from_slice(&observation.encode()?);
    decode_selected_failure(&bytes)?;
    Some(bytes)
}
fn decode_begin_tail(
    bytes: &[u8],
) -> Option<Option<crate::mac_graphics_begin_observation::BeginObservationV1>> {
    let base = crate::input_target_window::Failure::BYTES;
    let flags = u32::from_le_bytes(bytes.get(base + 8..base + 12)?.try_into().ok()?);
    let tail = bytes.get(FAILURE_BEGIN_OFFSET..)?;
    if flags & INPUT_FAILURE153_FLAG != 0 {
        decode_input_failure_tail(bytes)?.as_ref()?;
        return Some(None);
    }
    if flags & PARENT_CLOSE_FAILURE_FLAG != 0 {
        decode_parent_close_tail(bytes)?.as_ref()?;
        return Some(None);
    }
    if flags & (128 | 256 | 512 | 1024 | 2048 | 4096) != 0 {
        if flags & 64 != 0
            || (flags & 128 != 0 && decode_startup_tail(bytes)?.is_none())
            || (flags & 256 != 0 && decode_gtk_progress_tail(bytes)?.is_none())
            || (flags & 512 != 0 && decode_gtk_lifecycle_tail(bytes)?.is_none())
            || (flags & 1024 != 0 && decode_keymap_control_tail(bytes)?.is_none())
            || (flags & 2048 != 0 && decode_keymap_spawn_tail(bytes)?.is_none())
            || (flags & 4096 != 0 && decode_bootstrap_span_tail(bytes)?.is_none())
        {
            return None;
        }
        Some(None)
    } else if flags & 64 != 0 {
        Some(Some(
            crate::mac_graphics_begin_observation::BeginObservationV1::decode(tail)?,
        ))
    } else {
        tail.iter().all(|v| *v == 0).then_some(None)
    }
}
pub fn decode_begin_observation(
    bytes: &[u8],
) -> Option<Option<crate::mac_graphics_begin_observation::BeginObservationV1>> {
    decode_selected_failure(bytes)?;
    decode_begin_tail(bytes)
}

fn decode_input_failure_tail(bytes: &[u8]) -> Option<Option<crate::input_failure153::Snapshot>> {
    let base = crate::input_target_window::Failure::BYTES;
    let flags = u32::from_le_bytes(bytes.get(base + 8..base + 12)?.try_into().ok()?);
    if flags & INPUT_FAILURE153_FLAG == 0 {
        return Some(None);
    }
    if bytes.get(base..base + 2)? != INTERACTION_FAILURE_VERSION.to_le_bytes()
        || flags & (ALTERNATIVE_TAIL_FLAGS & !INPUT_FAILURE153_FLAG) != 0
    {
        return None;
    }
    Some(Some(crate::input_failure153::Snapshot::decode(
        bytes.get(FAILURE_BEGIN_OFFSET..)?,
    )?))
}
pub fn decode_input_failure_observation(
    bytes: &[u8],
) -> Option<Option<crate::input_failure153::Snapshot>> {
    decode_selected_failure(bytes)?;
    decode_input_failure_tail(bytes)
}
fn decode_parent_close_tail(
    bytes: &[u8],
) -> Option<Option<crate::input_parent_close::ParentCloseFailureV1>> {
    use crate::input_parent_close as p;
    let base = crate::input_target_window::Failure::BYTES;
    let flags = u32::from_le_bytes(bytes.get(base + 8..base + 12)?.try_into().ok()?);
    if flags & PARENT_CLOSE_FAILURE_FLAG == 0 {
        return Some(None);
    }
    let tail = bytes.get(FAILURE_BEGIN_OFFSET..)?;
    if bytes.get(base..base + 2)? != INTERACTION_FAILURE_VERSION.to_le_bytes()
        || flags & (ALTERNATIVE_TAIL_FLAGS & !PARENT_CLOSE_FAILURE_FLAG) != 0
        || tail.len() < p::BYTES
        || tail[p::BYTES..].iter().any(|v| *v != 0)
    {
        return None;
    }
    Some(Some(p::ParentCloseFailureV1::decode(&tail[..p::BYTES])?))
}
pub fn decode_parent_close_failure_observation(
    bytes: &[u8],
) -> Option<Option<crate::input_parent_close::ParentCloseFailureV1>> {
    decode_selected_failure(bytes)?;
    decode_parent_close_tail(bytes)
}
/// The Parent-phase refusal tail. The FAILED stage/reason must already name
/// the same site; no other alternative tail may be present.
pub fn attach_parent_close_failure(
    mut bytes: [u8; FAILURE_BYTES],
    value: crate::input_parent_close::ParentCloseFailureV1,
) -> Option<[u8; FAILURE_BYTES]> {
    let (failure, stage, reason, _, _, _, _, _, _, _) = decode_interaction_failure(&bytes)?;
    let base = crate::input_target_window::Failure::BYTES;
    let flags = u32::from_le_bytes(bytes[base + 8..base + 12].try_into().ok()?);
    if flags & ALTERNATIVE_TAIL_FLAGS != 0
        || bytes[FAILURE_BEGIN_OFFSET..].iter().any(|v| *v != 0)
        || stage != crate::input_parent_close::STAGE
        || reason != value.site as u32
        || !value.matches(&failure.scope, failure.prior_sequence)
    {
        return None;
    }
    let encoded = value.encode()?;
    bytes[base + 8..base + 12].copy_from_slice(&(flags | PARENT_CLOSE_FAILURE_FLAG).to_le_bytes());
    bytes[FAILURE_BEGIN_OFFSET..FAILURE_BEGIN_OFFSET + encoded.len()].copy_from_slice(&encoded);
    decode_selected_failure(&bytes)?;
    Some(bytes)
}
/// A new, explicit alternative tail. Optional startup/progress/control tails
/// are not recorded in this variant; none of their zero bytes mean success.
pub fn attach_input_failure_observation(
    mut bytes: [u8; FAILURE_BYTES],
    value: crate::input_failure153::Snapshot,
) -> Option<[u8; FAILURE_BYTES]> {
    let (failure, _, _, _, _, _, _, _, _, _) = decode_interaction_failure(&bytes)?;
    let base = crate::input_target_window::Failure::BYTES;
    let flags = u32::from_le_bytes(bytes[base + 8..base + 12].try_into().ok()?);
    if flags & ALTERNATIVE_TAIL_FLAGS != 0
        || bytes[FAILURE_BEGIN_OFFSET..].iter().any(|v| *v != 0)
        || !value.matches(&failure.scope, failure.prior_sequence)
    {
        return None;
    }
    bytes[base + 8..base + 12].copy_from_slice(&(flags | INPUT_FAILURE153_FLAG).to_le_bytes());
    bytes[FAILURE_BEGIN_OFFSET..].copy_from_slice(&value.encode()?);
    decode_selected_failure(&bytes)?;
    Some(bytes)
}
fn decode_startup_tail(bytes: &[u8]) -> Option<Option<crate::mac_graphics_startup::StartupV3>> {
    let base = crate::input_target_window::Failure::BYTES;
    let flags = u32::from_le_bytes(bytes.get(base + 8..base + 12)?.try_into().ok()?);
    if flags & 128 == 0 {
        return Some(None);
    }
    let tail = bytes.get(FAILURE_BEGIN_OFFSET..diagnostic_tail_end(flags))?;
    let used = crate::mac_graphics_startup::BYTES
        + if flags & 512 != 0 {
            crate::mac_graphics_gtk_progress::BYTES
                + crate::mac_graphics_gtk_lifecycle::LifecycleV1::BYTES
        } else if flags & 256 != 0 {
            crate::mac_graphics_gtk_progress::BYTES
        } else {
            0
        };
    if flags & 64 != 0 || tail[used..].iter().any(|v| *v != 0) {
        return None;
    }
    Some(Some(crate::mac_graphics_startup::StartupV3::decode(
        &tail[..crate::mac_graphics_startup::BYTES],
    )?))
}
pub fn decode_startup_observation(
    bytes: &[u8],
) -> Option<Option<crate::mac_graphics_startup::StartupV3>> {
    decode_selected_failure(bytes)?;
    decode_startup_tail(bytes)
}
pub fn attach_startup_observation(
    mut bytes: [u8; FAILURE_BYTES],
    value: crate::mac_graphics_startup::StartupV3,
) -> Option<[u8; FAILURE_BYTES]> {
    decode_selected_failure(&bytes)?;
    if bytes[FAILURE_BEGIN_OFFSET..].iter().any(|v| *v != 0) || !value.valid() {
        return None;
    }
    let base = crate::input_target_window::Failure::BYTES;
    let flags = u32::from_le_bytes(bytes[base + 8..base + 12].try_into().ok()?);
    if flags & 192 != 0 {
        return None;
    }
    bytes[base + 8..base + 12].copy_from_slice(&(flags | 128).to_le_bytes());
    bytes[FAILURE_BEGIN_OFFSET..FAILURE_BEGIN_OFFSET + crate::mac_graphics_startup::BYTES]
        .copy_from_slice(&value.encode());
    decode_selected_failure(&bytes)?;
    Some(bytes)
}
/// Select the diagnostic before attachment. Unrelated startup state never
/// prevents publication of the original, already valid failure.
pub fn with_applicable_startup(
    mut bytes: [u8; FAILURE_BYTES],
    value: Option<crate::mac_graphics_startup::StartupV3>,
) -> Option<[u8; FAILURE_BYTES]> {
    let (_, stage, _, _, _, launch, _, _, _, _) = decode_selected_failure(&bytes)?;
    if let (Some(value), Some(launch)) = (value, launch) {
        if stage == 0
            && launch
                .response
                .is_some_and(|r| value.matches_key(r.pid, launch.request_seq, launch.request_trace))
            && matches!(
                value.end,
                crate::mac_graphics_startup::SURFACE_DEADLINE
                    | crate::mac_graphics_startup::TRANSPORT_FAILURE
            )
            && (value.end == crate::mac_graphics_startup::SURFACE_DEADLINE) == (launch.cause == 14)
        {
            bytes = attach_startup_observation(bytes, value)?;
        }
    }
    Some(bytes)
}
const GTK_PROGRESS_OFFSET: usize = FAILURE_BEGIN_OFFSET + crate::mac_graphics_startup::BYTES;
const GTK_LIFECYCLE_OFFSET: usize = GTK_PROGRESS_OFFSET + crate::mac_graphics_gtk_progress::BYTES;
fn diagnostic_tail_end(flags: u32) -> usize {
    if flags & (1024 | 2048 | 4096) != 0 {
        FAILURE_KEYMAP_CONTROL_OFFSET
    } else {
        FAILURE_BYTES
    }
}
fn decode_gtk_progress_tail(
    bytes: &[u8],
) -> Option<Option<crate::mac_graphics_gtk_progress::ProgressV1>> {
    let base = crate::input_target_window::Failure::BYTES;
    let flags = u32::from_le_bytes(bytes.get(base + 8..base + 12)?.try_into().ok()?);
    if flags & 256 == 0 {
        return Some(None);
    }
    if flags & 64 != 0
        || bytes[if flags & 512 != 0 {
            GTK_LIFECYCLE_OFFSET + crate::mac_graphics_gtk_lifecycle::LifecycleV1::BYTES
        } else {
            GTK_LIFECYCLE_OFFSET
        }..diagnostic_tail_end(flags)]
            .iter()
            .any(|v| *v != 0)
        || (flags & 128 == 0
            && bytes[FAILURE_BEGIN_OFFSET..GTK_PROGRESS_OFFSET]
                .iter()
                .any(|v| *v != 0))
    {
        return None;
    }
    Some(Some(crate::mac_graphics_gtk_progress::ProgressV1::decode(
        &bytes[GTK_PROGRESS_OFFSET..GTK_PROGRESS_OFFSET + crate::mac_graphics_gtk_progress::BYTES],
    )?))
}
fn progress_matches_launch(
    p: crate::mac_graphics_gtk_progress::ProgressV1,
    stage: u32,
    launch: Option<GtkLaunchFailureV1>,
) -> bool {
    p.valid()
        && stage == 0
        && launch.is_some_and(|g| {
            g.cause == 14
                && g.request_seq == p.request_seq
                && g.request_trace == p.request_trace
                && g.response
                    .is_some_and(|r| r.status == abi::spawn::SPAWN_RESP_STATUS_OK && r.pid == p.pid)
        })
}
pub fn decode_gtk_progress_observation(
    bytes: &[u8],
) -> Option<Option<crate::mac_graphics_gtk_progress::ProgressV1>> {
    decode_selected_failure(bytes)?;
    decode_gtk_progress_tail(bytes)
}
pub fn attach_gtk_progress_observation(
    mut bytes: [u8; FAILURE_BYTES],
    p: crate::mac_graphics_gtk_progress::ProgressV1,
) -> Option<[u8; FAILURE_BYTES]> {
    let (_, stage, _, _, _, launch, _, _, _, _) = decode_selected_failure(&bytes)?;
    if !progress_matches_launch(p, stage, launch) || decode_gtk_progress_tail(&bytes)?.is_some() {
        return None;
    }
    let base = crate::input_target_window::Failure::BYTES;
    let flags = u32::from_le_bytes(bytes[base + 8..base + 12].try_into().ok()?);
    if flags & 64 != 0 {
        return None;
    }
    bytes[base + 8..base + 12].copy_from_slice(&(flags | 256).to_le_bytes());
    bytes[GTK_PROGRESS_OFFSET..GTK_PROGRESS_OFFSET + crate::mac_graphics_gtk_progress::BYTES]
        .copy_from_slice(&p.encode()?);
    decode_selected_failure(&bytes)?;
    Some(bytes)
}
pub fn with_applicable_gtk_progress(
    bytes: [u8; FAILURE_BYTES],
    p: Option<crate::mac_graphics_gtk_progress::ProgressV1>,
) -> Option<[u8; FAILURE_BYTES]> {
    let (_, stage, _, _, _, launch, _, _, _, _) = decode_selected_failure(&bytes)?;
    match p.filter(|p| progress_matches_launch(*p, stage, launch)) {
        Some(p) => attach_gtk_progress_observation(bytes, p),
        None => Some(bytes),
    }
}
fn decode_gtk_lifecycle_tail(
    bytes: &[u8],
) -> Option<Option<crate::mac_graphics_gtk_lifecycle::LifecycleV1>> {
    let base = crate::input_target_window::Failure::BYTES;
    let flags = u32::from_le_bytes(bytes.get(base + 8..base + 12)?.try_into().ok()?);
    if flags & 512 == 0 {
        return Some(None);
    }
    let end = GTK_LIFECYCLE_OFFSET + crate::mac_graphics_gtk_lifecycle::LifecycleV1::BYTES;
    if flags & 64 != 0
        || bytes[end..diagnostic_tail_end(flags)]
            .iter()
            .any(|v| *v != 0)
        || (flags & 128 == 0
            && bytes[FAILURE_BEGIN_OFFSET..GTK_PROGRESS_OFFSET]
                .iter()
                .any(|v| *v != 0))
        || (flags & 256 == 0
            && bytes[GTK_PROGRESS_OFFSET..GTK_LIFECYCLE_OFFSET]
                .iter()
                .any(|v| *v != 0))
    {
        return None;
    }
    Some(Some(
        crate::mac_graphics_gtk_lifecycle::LifecycleV1::decode(&bytes[GTK_LIFECYCLE_OFFSET..end])?,
    ))
}
fn lifecycle_matches_launch(
    p: crate::mac_graphics_gtk_lifecycle::LifecycleV1,
    stage: u32,
    launch: Option<GtkLaunchFailureV1>,
) -> bool {
    p.valid()
        && stage == 0
        && launch.is_some_and(|g| {
            g.cause == 14
                && g.request_seq == p.request_seq
                && g.request_trace == p.request_trace
                && g.response
                    .is_some_and(|r| r.status == abi::spawn::SPAWN_RESP_STATUS_OK && r.pid == p.pid)
        })
}
pub fn decode_gtk_lifecycle_observation(
    bytes: &[u8],
) -> Option<Option<crate::mac_graphics_gtk_lifecycle::LifecycleV1>> {
    decode_selected_failure(bytes)?;
    decode_gtk_lifecycle_tail(bytes)
}
pub fn with_applicable_gtk_lifecycle(
    mut bytes: [u8; FAILURE_BYTES],
    p: Option<crate::mac_graphics_gtk_lifecycle::LifecycleV1>,
) -> Option<[u8; FAILURE_BYTES]> {
    let (_, stage, _, _, _, launch, _, _, _, _) = decode_selected_failure(&bytes)?;
    let Some(p) = p.filter(|p| lifecycle_matches_launch(*p, stage, launch)) else {
        return Some(bytes);
    };
    if decode_gtk_lifecycle_tail(&bytes)?.is_some() {
        return None;
    }
    let base = crate::input_target_window::Failure::BYTES;
    let flags = u32::from_le_bytes(bytes[base + 8..base + 12].try_into().ok()?);
    if flags & 64 != 0 {
        return None;
    }
    bytes[base + 8..base + 12].copy_from_slice(&(flags | 512).to_le_bytes());
    bytes[GTK_LIFECYCLE_OFFSET
        ..GTK_LIFECYCLE_OFFSET + crate::mac_graphics_gtk_lifecycle::LifecycleV1::BYTES]
        .copy_from_slice(&p.encode()?);
    decode_selected_failure(&bytes)?;
    Some(bytes)
}

fn decode_keymap_spawn_tail(
    bytes: &[u8],
) -> Option<Option<crate::mac_graphics_keymap::spawn::ProgressV1>> {
    let base = crate::input_target_window::Failure::BYTES;
    let flags = u32::from_le_bytes(bytes.get(base + 8..base + 12)?.try_into().ok()?);
    if flags & 2048 == 0 {
        return Some(None);
    }
    if flags & (64 | 1024 | 4096 | 16) != 0
        || (flags & 128 == 0
            && bytes[FAILURE_BEGIN_OFFSET..GTK_PROGRESS_OFFSET]
                .iter()
                .any(|v| *v != 0))
        || (flags & 256 == 0
            && bytes[GTK_PROGRESS_OFFSET..GTK_LIFECYCLE_OFFSET]
                .iter()
                .any(|v| *v != 0))
        || (flags & 512 == 0
            && bytes[GTK_LIFECYCLE_OFFSET..FAILURE_KEYMAP_CONTROL_OFFSET]
                .iter()
                .any(|v| *v != 0))
    {
        return None;
    }
    Some(Some(crate::mac_graphics_keymap::spawn::ProgressV1::decode(
        &bytes[FAILURE_KEYMAP_CONTROL_OFFSET..],
    )?))
}
fn spawn_matches_failure(
    p: crate::mac_graphics_keymap::spawn::ProgressV1,
    scope: &crate::input_target_window::Scope,
    stage: u32,
    wait: crate::mac_graphics_gtk_surface::GtkWaitGuardV1,
    launch: Option<GtkLaunchFailureV1>,
) -> bool {
    use sha2::{Digest, Sha256};
    p.valid()
        && matches!(stage, 0 | 4)
        && p.helper_pid == 0
        && matches!(p.phase, 1 | 2)
        && p.first_failure != 0
        && p.scope_digest == <[u8; 32]>::from(Sha256::digest(scope.encode()))
        && (wait.query_state == crate::mac_graphics_gtk_surface::GtkWaitQueryStateV1::NotApplicable
            || wait.target_pid == p.gtk_pid)
        && launch.is_some_and(|g| {
            g.cause == 18
                && g.response.is_some_and(|r| {
                    r.status == abi::spawn::SPAWN_RESP_STATUS_OK && r.pid == p.gtk_pid
                })
        })
}
pub fn decode_keymap_spawn_observation(
    bytes: &[u8],
) -> Option<Option<crate::mac_graphics_keymap::spawn::ProgressV1>> {
    decode_selected_failure(bytes)?;
    decode_keymap_spawn_tail(bytes)
}
/// The old control snapshot is retained once a helper was admitted. The same
/// alternative tail records pending-spawn timing only for a bound seat failure.
/// It neither expands the payload nor changes the original failure verdict.
pub fn with_applicable_keymap_spawn(
    mut bytes: [u8; FAILURE_BYTES],
    progress: Option<crate::mac_graphics_keymap::spawn::ProgressV1>,
) -> Option<[u8; FAILURE_BYTES]> {
    let (failure, stage, _, _, _, launch, _, wait, lifecycle, _) = decode_selected_failure(&bytes)?;
    let Some(p) = progress else {
        return Some(bytes);
    };
    if lifecycle.is_some() || !launch.is_some_and(|g| g.cause == 18) {
        return Some(bytes);
    }
    if !spawn_matches_failure(p, &failure.scope, stage, wait, launch) {
        return None;
    }
    let base = crate::input_target_window::Failure::BYTES;
    let flags = u32::from_le_bytes(bytes[base + 8..base + 12].try_into().ok()?);
    if flags & (64 | 1024 | 2048 | 4096) != 0 {
        return None;
    }
    bytes[base + 8..base + 12].copy_from_slice(&(flags | 2048).to_le_bytes());
    bytes[FAILURE_KEYMAP_CONTROL_OFFSET..].copy_from_slice(&p.encode()?);
    decode_selected_failure(&bytes)?;
    Some(bytes)
}

fn decode_bootstrap_span_tail(
    bytes: &[u8],
) -> Option<Option<crate::mac_graphics_bootstrap_span::Snapshot>> {
    let base = crate::input_target_window::Failure::BYTES;
    let flags = u32::from_le_bytes(bytes.get(base + 8..base + 12)?.try_into().ok()?);
    if flags & 4096 == 0 {
        return Some(None);
    }
    let end = FAILURE_KEYMAP_CONTROL_OFFSET + crate::mac_graphics_bootstrap_span::BYTES;
    if flags & (64 | 1024 | 2048) != 0
        || flags & 128 == 0
        || bytes.get(end..)?.iter().any(|v| *v != 0)
        || (flags & 256 == 0
            && bytes[GTK_PROGRESS_OFFSET..GTK_LIFECYCLE_OFFSET]
                .iter()
                .any(|v| *v != 0))
        || (flags & 512 == 0
            && bytes[GTK_LIFECYCLE_OFFSET..FAILURE_KEYMAP_CONTROL_OFFSET]
                .iter()
                .any(|v| *v != 0))
    {
        return None;
    }
    Some(Some(crate::mac_graphics_bootstrap_span::Snapshot::decode(
        &bytes[FAILURE_KEYMAP_CONTROL_OFFSET..end],
    )?))
}
fn bootstrap_span_matches_failure(
    p: crate::mac_graphics_bootstrap_span::Snapshot,
    stage: u32,
    launch: Option<GtkLaunchFailureV1>,
    startup: Option<crate::mac_graphics_startup::StartupV3>,
) -> bool {
    p.valid()
        && p.flags & 1 != 0
        && stage == 0
        && launch.is_some_and(|g| {
            g.cause == 14
                && g.response.is_some_and(|r| {
                    r.status == abi::spawn::SPAWN_RESP_STATUS_OK
                        && p.matches(r.pid, g.request_seq, g.request_trace)
                })
        })
        && startup.is_some_and(|s| {
            s.end == crate::mac_graphics_startup::SURFACE_DEADLINE
                && p.matches(s.pid, s.request_seq, s.request_trace)
        })
}
pub fn decode_bootstrap_span_observation(
    bytes: &[u8],
) -> Option<Option<crate::mac_graphics_bootstrap_span::Snapshot>> {
    decode_selected_failure(bytes)?;
    decode_bootstrap_span_tail(bytes)
}
/// The alternative fixed tail records startup latency only at SurfaceDeadline.
/// The original failure and all live completion criteria are unchanged.
pub fn with_applicable_bootstrap_span(
    mut bytes: [u8; FAILURE_BYTES],
    span: Option<crate::mac_graphics_bootstrap_span::Snapshot>,
) -> Option<[u8; FAILURE_BYTES]> {
    let (_, stage, _, _, _, launch, _, _, _, _) = decode_selected_failure(&bytes)?;
    let Some(p) = span else {
        return Some(bytes);
    };
    if !launch.is_some_and(|g| g.cause == 14) {
        return Some(bytes);
    }
    if !bootstrap_span_matches_failure(p, stage, launch, decode_startup_tail(&bytes)?) {
        return None;
    }
    let base = crate::input_target_window::Failure::BYTES;
    let flags = u32::from_le_bytes(bytes[base + 8..base + 12].try_into().ok()?);
    if flags & (64 | 1024 | 2048 | 4096) != 0 {
        return None;
    }
    bytes[base + 8..base + 12].copy_from_slice(&(flags | 4096).to_le_bytes());
    let end = FAILURE_KEYMAP_CONTROL_OFFSET + crate::mac_graphics_bootstrap_span::BYTES;
    bytes[FAILURE_KEYMAP_CONTROL_OFFSET..end].copy_from_slice(&p.encode()?);
    decode_selected_failure(&bytes)?;
    Some(bytes)
}

fn decode_keymap_control_tail(
    bytes: &[u8],
) -> Option<Option<crate::mac_graphics_keymap::control::ProgressV1>> {
    let base = crate::input_target_window::Failure::BYTES;
    let flags = u32::from_le_bytes(bytes.get(base + 8..base + 12)?.try_into().ok()?);
    if flags & 1024 == 0 {
        return Some(None);
    }
    let end =
        FAILURE_KEYMAP_CONTROL_OFFSET + crate::mac_graphics_keymap::control::ProgressV1::BYTES;
    if flags & (64 | 2048 | 4096) != 0
        || flags & 16 == 0
        || bytes.get(end..)?.iter().any(|v| *v != 0)
        || (flags & 128 == 0
            && bytes[FAILURE_BEGIN_OFFSET..GTK_PROGRESS_OFFSET]
                .iter()
                .any(|v| *v != 0))
        || (flags & 256 == 0
            && bytes[GTK_PROGRESS_OFFSET..GTK_LIFECYCLE_OFFSET]
                .iter()
                .any(|v| *v != 0))
        || (flags & 512 == 0
            && bytes[GTK_LIFECYCLE_OFFSET..FAILURE_KEYMAP_CONTROL_OFFSET]
                .iter()
                .any(|v| *v != 0))
    {
        return None;
    }
    Some(Some(
        crate::mac_graphics_keymap::control::ProgressV1::decode(
            &bytes[FAILURE_KEYMAP_CONTROL_OFFSET..end],
        )?,
    ))
}

pub fn decode_keymap_control_observation(
    bytes: &[u8],
) -> Option<Option<crate::mac_graphics_keymap::control::ProgressV1>> {
    decode_selected_failure(bytes)?;
    decode_keymap_control_tail(bytes)
}

/// Bound to the already retained Lifecycle/request/helper. An unrelated begin
/// diagnostic owns the alternative tail; no protocol call or retry is added.
pub fn with_applicable_keymap_control(
    mut bytes: [u8; FAILURE_BYTES],
    progress: Option<crate::mac_graphics_keymap::control::ProgressV1>,
) -> Option<[u8; FAILURE_BYTES]> {
    let (_, _, _, _, _, _, _, _, lifecycle, _) = decode_selected_failure(&bytes)?;
    let base = crate::input_target_window::Failure::BYTES;
    let flags = u32::from_le_bytes(bytes[base + 8..base + 12].try_into().ok()?);
    let (Some(progress), Some(lifecycle)) = (progress, lifecycle) else {
        return Some(bytes);
    };
    if flags & (64 | 4096) != 0 {
        return Some(bytes);
    }
    if !progress.matches(lifecycle) || flags & 1024 != 0 {
        return None;
    }
    bytes[base + 8..base + 12].copy_from_slice(&(flags | 1024).to_le_bytes());
    let end =
        FAILURE_KEYMAP_CONTROL_OFFSET + crate::mac_graphics_keymap::control::ProgressV1::BYTES;
    bytes[FAILURE_KEYMAP_CONTROL_OFFSET..end].copy_from_slice(&progress.encode()?);
    decode_selected_failure(&bytes)?;
    Some(bytes)
}
fn activation_matches_launch(
    activation: &abi::initial_image_activation::FailureObservationV1,
    stage: u32,
    launch: Option<GtkLaunchFailureV1>,
) -> bool {
    activation.valid()
        && stage == 0
        && launch.is_some_and(|g| {
            g.cause == 9
                && g.request_seq == activation.request_seq
                && g.request_trace == activation.request_trace
                && g.response.is_some_and(|r| {
                    r.req_seq == activation.request_seq
                        && r.status == abi::spawn::SPAWN_RESP_STATUS_ERROR
                        && r.reason == abi::spawn::SPAWN_REASON_INTERNAL
                        && r.pid == 0
                        && r.cap_count == 0
                })
        })
}

fn lifecycle_matches_failure(
    lifecycle: crate::mac_graphics_keymap::LifecycleV1,
    scope: &crate::input_target_window::Scope,
    wait: crate::mac_graphics_gtk_surface::GtkWaitGuardV1,
    launch: Option<GtkLaunchFailureV1>,
) -> bool {
    use crate::mac_graphics_gtk_surface::GtkWaitQueryStateV1;
    use sha2::{Digest, Sha256};
    lifecycle.valid()
        && lifecycle.request.run_scope_digest == <[u8; 32]>::from(Sha256::digest(scope.encode()))
        && (wait.query_state == GtkWaitQueryStateV1::NotApplicable
            || lifecycle.request.gtk_pid == wait.target_pid)
        && launch.is_none_or(|g| {
            g.response.is_some_and(|r| {
                r.status == abi::spawn::SPAWN_RESP_STATUS_OK && r.pid == lifecycle.request.gtk_pid
            })
        })
}
/// A failure receipt remains diagnostic even when prior delivery metadata is
/// available. Match the actual retained source; never infer FD success from exit.
pub fn keymap_lifecycle_matches_source(
    lifecycle: &crate::mac_graphics_keymap::LifecycleV1,
    gtk: &crate::mac_graphics_gtk_surface::GtkSurfaceV1,
    seat: Option<&crate::mac_graphics_seat::GtkSeatV1>,
) -> bool {
    lifecycle.valid()
        && gtk.valid()
        && lifecycle.request.gtk_pid == gtk.pid
        && lifecycle.request.client_tag == gtk.client_tag
        && seat.is_none_or(|s| {
            s.valid()
                && s.pid == lifecycle.request.gtk_pid
                && s.client_tag == lifecycle.request.client_tag
                && s.keyboard_object == lifecycle.request.keyboard_object
                && s.helper_request_nonce == lifecycle.request.request_nonce
                && s.helper_request_seq == lifecycle.request_seq
                && s.helper_request_trace == lifecycle.request_trace
                && s.helper_outcome.helper_pid == lifecycle.helper_pid
                && s.keymap_start == lifecycle.request.start
                && s.keymap_end == lifecycle.request.end
                && s.keymap_size == lifecycle.request.keymap_len
                && s.keymap_digest == lifecycle.request.keymap_digest
                && s.helper_outcome
                    .matches(&lifecycle.request, lifecycle.helper_pid)
                && lifecycle
                    .exit_status
                    .is_none_or(|status| status == s.helper_exit_status)
        })
}
fn dbus_matches_source(
    dbus: crate::mac_graphics_dbus_probe::Snapshot,
    gtk: Option<GtkLaunchFailureV1>,
    wait: crate::mac_graphics_gtk_surface::GtkWaitGuardV1,
) -> bool {
    dbus.valid()
        && gtk.map_or_else(
            || {
                // A normal accepted launch has no launch-failure DTO. Its retained
                // wait receipt still names the exact full PID/request/trace, even
                // for an unavailable ABI query. Never replace unknown identity.
                wait.matches_binding(dbus.pid, dbus.request_seq, dbus.request_trace)
            },
            |g| {
                g.request_seq == dbus.request_seq
                    && g.request_trace == dbus.request_trace
                    && g.response.is_some_and(|r| {
                        r.pid == dbus.pid && r.status == abi::spawn::SPAWN_RESP_STATUS_OK
                    })
            },
        )
}
fn wait_matches_launch(
    wait: crate::mac_graphics_gtk_surface::GtkWaitGuardV1,
    gtk: Option<GtkLaunchFailureV1>,
) -> bool {
    use crate::mac_graphics_gtk_surface::GtkWaitQueryStateV1;
    wait.valid()
        && gtk.is_none_or(|g| {
            if let Some(response) = g.response
                && response.status == abi::spawn::SPAWN_RESP_STATUS_OK
                && abi::proc::is_dynamic_pid_v1(response.pid)
            {
                wait.matches_binding(response.pid, g.request_seq, g.request_trace)
            } else {
                wait.query_state == GtkWaitQueryStateV1::NotApplicable
            }
        })
}
pub type DecodedFailure = (
    crate::input_target_window::Failure,
    u32,
    u32,
    Option<ClearReadbackV1>,
    Option<IrqFailureObservationV1>,
    Option<GtkLaunchFailureV1>,
    Option<crate::mac_graphics_dbus_probe::Snapshot>,
    crate::mac_graphics_gtk_surface::GtkWaitGuardV1,
    Option<crate::mac_graphics_keymap::LifecycleV1>,
    Option<abi::initial_image_activation::FailureObservationV1>,
);
pub fn decode_failure(bytes: &[u8]) -> Option<DecodedFailure> {
    let base = crate::input_target_window::Failure::BYTES;
    if bytes.get(base..base + 2) != Some(&FAILURE_VERSION.to_le_bytes()) {
        return None;
    }
    decode_selected_failure(bytes)
}
pub fn decode_interaction_failure(bytes: &[u8]) -> Option<DecodedFailure> {
    let base = crate::input_target_window::Failure::BYTES;
    if bytes.get(base..base + 2) != Some(&INTERACTION_FAILURE_VERSION.to_le_bytes()) {
        return None;
    }
    decode_selected_failure(bytes)
}
fn decode_selected_failure(
    bytes: &[u8],
) -> Option<(
    crate::input_target_window::Failure,
    u32,
    u32,
    Option<ClearReadbackV1>,
    Option<IrqFailureObservationV1>,
    Option<GtkLaunchFailureV1>,
    Option<crate::mac_graphics_dbus_probe::Snapshot>,
    crate::mac_graphics_gtk_surface::GtkWaitGuardV1,
    Option<crate::mac_graphics_keymap::LifecycleV1>,
    Option<abi::initial_image_activation::FailureObservationV1>,
)> {
    let base = crate::input_target_window::Failure::BYTES;
    if bytes.len() != FAILURE_BYTES
        || ![FAILURE_VERSION, INTERACTION_FAILURE_VERSION]
            .contains(&u16::from_le_bytes(bytes[base..base + 2].try_into().ok()?))
        || bytes[base + 2..base + 4] != (FAILURE_BYTES as u16).to_le_bytes()
    {
        return None;
    }
    let failure = if bytes[base..base + 2] == INTERACTION_FAILURE_VERSION.to_le_bytes() {
        crate::input_target_window::Failure::decode_interaction(&bytes[..base])?
    } else {
        crate::input_target_window::Failure::decode(&bytes[..base])?
    };
    let stage = u32::from_le_bytes(bytes[base + 4..base + 8].try_into().ok()?);
    render_stage_label(stage)?;
    let capture_reason = u32::from_le_bytes(bytes[base + 12..base + 16].try_into().ok()?);
    failure_reason_label(stage, capture_reason)?;
    if !capture_reason_matches_stage(stage, capture_reason) {
        return None;
    }
    let flags = u32::from_le_bytes(bytes[base + 8..base + 12].try_into().ok()?);
    if flags & !32767 != 0 {
        return None;
    }
    if let Some(input) = decode_input_failure_tail(bytes)? {
        if !input.matches(&failure.scope, failure.prior_sequence) {
            return None;
        }
    }
    if let Some(parent) = decode_parent_close_tail(bytes)? {
        if stage != crate::input_parent_close::STAGE
            || capture_reason != parent.site as u32
            || !parent.matches(&failure.scope, failure.prior_sequence)
        {
            return None;
        }
    }
    let clear_bytes = &bytes[base + 16..base + 16 + ClearReadbackV1::BYTES];
    let clear = if flags & 1 != 0 {
        Some(ClearReadbackV1::decode(clear_bytes)?)
    } else if clear_bytes.iter().all(|b| *b == 0) {
        None
    } else {
        return None;
    };
    let irq_bytes = &bytes[base + 16 + ClearReadbackV1::BYTES
        ..base + 16 + ClearReadbackV1::BYTES + IrqFailureObservationV1::BYTES];
    let irq_failure = if flags & 2 != 0 {
        Some(IrqFailureObservationV1::decode(irq_bytes)?)
    } else if irq_bytes.iter().all(|b| *b == 0) {
        None
    } else {
        return None;
    };
    if irq_failure.is_some_and(|v| stage != 5 || capture_reason != v.cause as u32) {
        return None;
    };
    if (stage == 5 && IrqFailureCauseV1::from_code(capture_reason).is_some())
        != irq_failure.is_some()
    {
        return None;
    }
    let gtk_bytes = &bytes[FAILURE_GTK_OFFSET..FAILURE_DBUS_OFFSET];
    let gtk_launch_failure = if flags & 4 != 0 {
        Some(GtkLaunchFailureV1::decode(gtk_bytes)?)
    } else if gtk_bytes == [0; GtkLaunchFailureV1::BYTES] {
        None
    } else {
        return None;
    };
    if gtk_launch_failure.is_some_and(|v| {
        (!matches!(stage, 0 | 4)) || (stage == 0 && clear.is_some()) || (stage == 4 && v.cause < 14)
    }) {
        return None;
    }
    let dbus_bytes = &bytes[FAILURE_DBUS_OFFSET..FAILURE_WAIT_GUARD_OFFSET];
    let dbus = if flags & 8 != 0 {
        Some(crate::mac_graphics_dbus_probe::Snapshot::decode(
            dbus_bytes,
        )?)
    } else if dbus_bytes == [0; crate::mac_graphics_dbus_probe::Snapshot::BYTES] {
        None
    } else {
        return None;
    };
    let wait = crate::mac_graphics_gtk_surface::GtkWaitGuardV1::decode(
        &bytes[FAILURE_WAIT_GUARD_OFFSET..FAILURE_KEYMAP_LIFECYCLE_OFFSET],
    )?;
    if !wait_matches_launch(wait, gtk_launch_failure)
        || !composition_reason_has_source(stage, capture_reason, wait)
    {
        return None;
    }
    if dbus.is_some_and(|v| !dbus_matches_source(v, gtk_launch_failure, wait)) {
        return None;
    }
    let lifecycle_bytes = &bytes[FAILURE_KEYMAP_LIFECYCLE_OFFSET..FAILURE_ACTIVATION_OFFSET];
    let lifecycle = if flags & 16 != 0 {
        Some(crate::mac_graphics_keymap::LifecycleV1::decode(
            lifecycle_bytes,
        )?)
    } else if lifecycle_bytes == [0; crate::mac_graphics_keymap::LifecycleV1::BYTES] {
        None
    } else {
        return None;
    };
    if lifecycle
        .is_some_and(|v| !lifecycle_matches_failure(v, &failure.scope, wait, gtk_launch_failure))
    {
        return None;
    }
    if let Some(progress) = decode_keymap_control_tail(bytes)? {
        if !lifecycle.is_some_and(|lifecycle| progress.matches(lifecycle)) {
            return None;
        }
    }
    if let Some(p) = decode_keymap_spawn_tail(bytes)? {
        if !spawn_matches_failure(p, &failure.scope, stage, wait, gtk_launch_failure)
            || lifecycle.is_some()
        {
            return None;
        }
    }
    let activation_bytes = &bytes[FAILURE_ACTIVATION_OFFSET..FAILURE_BEGIN_OFFSET];
    let activation = if flags & 32 != 0 {
        Some(abi::initial_image_activation::FailureObservationV1::decode(
            activation_bytes,
        )?)
    } else if activation_bytes == [0; abi::initial_image_activation::FailureObservationV1::BYTES] {
        None
    } else {
        return None;
    };
    if activation.is_some_and(|v| !activation_matches_launch(&v, stage, gtk_launch_failure)) {
        return None;
    }
    if let Some(progress) = decode_gtk_progress_tail(bytes)? {
        if !progress_matches_launch(progress, stage, gtk_launch_failure) {
            return None;
        }
    }
    if let Some(lifecycle) = decode_gtk_lifecycle_tail(bytes)? {
        if !lifecycle_matches_launch(lifecycle, stage, gtk_launch_failure) {
            return None;
        }
    }
    if let Some(startup) = decode_startup_tail(bytes)? {
        let launch = gtk_launch_failure?;
        let response = launch.response?;
        if stage != 0
            || !startup.matches_key(response.pid, launch.request_seq, launch.request_trace)
            || !matches!(
                startup.end,
                crate::mac_graphics_startup::SURFACE_DEADLINE
                    | crate::mac_graphics_startup::TRANSPORT_FAILURE
            )
            || (startup.end == crate::mac_graphics_startup::SURFACE_DEADLINE)
                != (launch.cause == 14)
        {
            return None;
        }
    }
    if let Some(span) = decode_bootstrap_span_tail(bytes)? {
        if !bootstrap_span_matches_failure(
            span,
            stage,
            gtk_launch_failure,
            decode_startup_tail(bytes)?,
        ) {
            return None;
        }
    }
    if let Some(begin) = decode_begin_tail(bytes)? {
        if stage != 4
            || capture_reason != CompositionFailureV1::BeginSession as u32
            || begin
                .runtime
                .zip(clear)
                .is_some_and(|(r, c)| r.generation != c.lifecycle_generation)
        {
            return None;
        }
    }
    Some((
        failure,
        stage,
        capture_reason,
        clear,
        irq_failure,
        gtk_launch_failure,
        dbus,
        wait,
        lifecycle,
        activation,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn gtk_launch_failure_preserves_actual_denial_and_rejects_malformed_or_unbound_outcomes() {
        let v = GtkLaunchFailureV1 {
            cause: 9,
            request_seq: 10,
            request_trace: 16,
            response: Some(abi::spawn::SpawnResponseV2 {
                req_seq: 10,
                status: abi::spawn::SPAWN_RESP_STATUS_DENIED,
                reason: abi::spawn::SPAWN_REASON_POLICY_DENY,
                pid: 0,
                cap_count: 0,
            }),
        };
        assert!(v.valid());
        assert_eq!(GtkLaunchFailureV1::decode(&v.encode()), Some(v));
        for at in [0, 2, 4, 24, 28, 32, 56] {
            let mut b = v.encode();
            b[at] ^= 0x80;
            assert!(GtkLaunchFailureV1::decode(&b).is_none(), "offset {at}");
        }
        assert!(
            !GtkLaunchFailureV1 {
                response: None,
                ..v
            }
            .valid()
        );
        assert!(
            !GtkLaunchFailureV1 {
                request_seq: 0,
                request_trace: 0,
                ..v
            }
            .valid()
        );
        let deadline = GtkLaunchFailureV1 {
            cause: 12,
            response: None,
            ..v
        };
        assert_eq!(
            GtkLaunchFailureV1::decode(&deadline.encode()),
            Some(deadline)
        );
    }
    #[test]
    fn configuration_receipt_rejects_unknown_event_generation_and_missing_clear() {
        let receipt = DisplayConfigurationReceiptV1 {
            generation_before: 5,
            generation_after: 5,
            event_count: 1,
            endpoint: 40,
            num_scanouts: 1,
            num_capsets: 2,
            events_before: 1,
            clear_mask: 1,
            events_after: 0,
            width: 1280,
            height: 720,
            stride_bytes: 5120,
            irq_delivery: 7,
        };
        assert!(receipt.valid());
        assert_eq!(
            DisplayConfigurationReceiptV1::decode(&receipt.encode()),
            Some(receipt)
        );
        for offset in [0, 2, 4, 9, 10, 20, 28, 32, 36, 60] {
            let mut wrong = receipt.encode();
            wrong[offset] ^= 0x80;
            assert!(
                DisplayConfigurationReceiptV1::decode(&wrong).is_none(),
                "offset {offset}"
            );
        }
        assert!(
            !DisplayConfigurationReceiptV1 {
                event_count: 0,
                ..receipt
            }
            .valid()
        );
        assert!(
            !DisplayConfigurationReceiptV1 {
                irq_delivery: 0,
                ..receipt
            }
            .valid()
        );
        let increased = DisplayConfigurationReceiptV1 {
            event_count: 2,
            irq_delivery: 9,
            ..receipt
        };
        assert_eq!(
            DisplayConfigurationReceiptV1::decode(&increased.encode()),
            Some(increased)
        );
    }
    #[test]
    fn exact_clear_pixels_fences_reserved_and_wrap_are_checked() {
        let mut pixels = [0u8; 256];
        for p in pixels.chunks_exact_mut(4) {
            p.copy_from_slice(&[0, 0, 255, 255]);
        }
        let value = ClearReadbackV1 {
            lifecycle_generation: 5,
            context_id: 1,
            resource_id: 2,
            clear_fence: 7,
            readback_fence: 8,
            clear_used_idx: u16::MAX,
            readback_used_idx: 0,
            pixel_bgra_digest: Sha256::digest(pixels).into(),
        };
        let bytes = value.encode();
        assert_eq!(ClearReadbackV1::decode(&bytes), Some(value));
        for offset in [0, 4, 16, 20, 24, 32, 40, 42, 44, 48, 80] {
            let mut wrong = bytes;
            wrong[offset] ^= 1;
            assert!(ClearReadbackV1::decode(&wrong).is_none(), "offset {offset}");
        }
        let mut zero_generation = bytes;
        zero_generation[8..16].fill(0);
        assert!(ClearReadbackV1::decode(&zero_generation).is_none());
    }
}
