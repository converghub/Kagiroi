//! Finite, write-boundary-preserving stdout prefix for the fixed GTK diagnostic.
//! This is diagnostic data. A frozen prefix never implies producer termination.
extern crate alloc;
use alloc::vec::Vec;
use sha2::{Digest, Sha256};
#[path = "gtk_cold_capture_memory.rs"]
mod memory;
pub use memory::*;

pub const RUN_PATH: &str = "/etc/kagiroi-gtk-cold-search119.run";
/// The fixed workload identity is exactly 64 lowercase hexadecimal bytes.
pub fn run_digest(bytes: &[u8]) -> Option<[u8; 32]> {
    if bytes.len() != 64 {
        return None;
    }
    let mut out = [0; 32];
    fn nibble(b: u8) -> Option<u8> {
        match b {
            b'0'..=b'9' => Some(b - b'0'),
            b'a'..=b'f' => Some(b - b'a' + 10),
            _ => None,
        }
    }
    for (i, p) in bytes.chunks_exact(2).enumerate() {
        out[i] = nibble(p[0])? * 16 + nibble(p[1])?;
    }
    (out != [0; 32]).then_some(out)
}

pub const HEADER_BYTES: usize = 256;
pub const MAX_BODY_BYTES: usize = 4 * 1024 * 1024;
pub const MAX_RECORDS: u32 = 16384;
pub const MAX_BYTES: usize = HEADER_BYTES + MAX_BODY_BYTES + 32;
pub const REGISTERED: u32 = 1;
pub const BOUND: u32 = 2;
pub const FROZEN_PREFIX: u32 = 4;
pub const EMPTY_AT_FREEZE: u32 = 8;
pub const PRODUCER_CLOSED: u32 = 16;
pub const Q_ALLOCATION: u32 = 1;
pub const Q_OVERFLOW: u32 = 2;
pub const Q_WRITE_SHAPE: u32 = 4;

/// The private diagnostic keeps its actual transport flag separate from the
/// existing GTK value-trace contract. This pair grants no sink admission.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TracePair {
    transport: u64,
    functional: u64,
}
impl TracePair {
    pub fn new(transport: u64) -> Option<Self> {
        abi::spawn::spawn_trace_requires_stdout_sink_binding(transport).then_some(Self {
            transport,
            functional: transport & abi::spawn::SPAWN_TRACE_ID_VALUE_MASK,
        })
    }
    pub fn transport(self) -> u64 {
        self.transport
    }
    pub fn functional(self) -> u64 {
        self.functional
    }
    pub fn matches(transport: u64, functional: u64) -> bool {
        Self::new(transport).is_some_and(|p| p.functional == functional)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Binding {
    pub run: [u8; 32],
    pub pid: u32,
    pub generation: u32,
    pub request_sequence: u64,
    pub trace: u64,
    pub scope: [u8; 32],
}
impl Binding {
    pub fn valid(&self) -> bool {
        self.run != [0; 32]
            && abi::proc::exact_pid_identity_is_valid_v1(self.pid)
            && self.generation == abi::proc::pid_generation_v1(self.pid)
            && self.request_sequence != 0
            && TracePair::new(self.trace).is_some()
            && self.scope != [0; 32]
    }
}

pub struct Prefix {
    body: Vec<u8>,
    count: u32,
    quality: u32,
    frozen: bool,
}
impl Default for Prefix {
    fn default() -> Self {
        Self::new()
    }
}
impl Prefix {
    pub const fn new() -> Self {
        Self {
            body: Vec::new(),
            count: 0,
            quality: 0,
            frozen: false,
        }
    }
    /// All source write boundaries are retained, including ordinary output.
    /// An overflow is sticky; later bytes cannot create a complete capture.
    pub fn record(&mut self, bytes: &[u8]) {
        if self.frozen {
            return;
        }
        if bytes.is_empty() || bytes.len() > 2048 {
            self.quality |= Q_WRITE_SHAPE;
            return;
        }
        if self.count >= MAX_RECORDS
            || self
                .body
                .len()
                .checked_add(4 + bytes.len())
                .is_none_or(|n| n > MAX_BODY_BYTES)
        {
            self.quality |= Q_OVERFLOW;
            return;
        }
        if self.body.try_reserve(4 + bytes.len()).is_err() {
            self.quality |= Q_ALLOCATION;
            return;
        }
        self.body
            .extend_from_slice(&(bytes.len() as u32).to_le_bytes());
        self.body.extend_from_slice(bytes);
        self.count += 1;
    }
    /// Call after functional measurement. Bulk hashing/allocation is absent
    /// from the GTK candidate/semantic measurement path.
    pub fn freeze(
        &mut self,
        binding: Binding,
        flags: u32,
        loss: u64,
        counter: u64,
        frequency: u64,
        dso: [u8; 32],
        gtk: [u8; 32],
    ) -> Option<Vec<u8>> {
        if self.frozen
            || !binding.valid()
            || flags & !31 != 0
            || flags & (REGISTERED | BOUND | FROZEN_PREFIX) != 7
            || (flags & PRODUCER_CLOSED != 0 && flags & EMPTY_AT_FREEZE == 0)
            || counter == 0
            || frequency == 0
            || dso == [0; 32]
            || gtk == [0; 32]
        {
            return None;
        }
        self.frozen = true;
        let mut out = Vec::new();
        out.try_reserve_exact(HEADER_BYTES + self.body.len() + 32)
            .ok()?;
        out.resize(HEADER_BYTES, 0);
        out[..8].copy_from_slice(b"KCSCAP01");
        out[8..10].copy_from_slice(&1u16.to_le_bytes());
        out[10..12].copy_from_slice(&(HEADER_BYTES as u16).to_le_bytes());
        let total = HEADER_BYTES + self.body.len() + 32;
        out[12..16].copy_from_slice(&(total as u32).to_le_bytes());
        out[16..48].copy_from_slice(&binding.run);
        for (offset, value) in [
            (48, binding.pid),
            (52, binding.generation),
            (72, flags),
            (76, self.quality),
            (88, self.count),
            (92, self.body.len() as u32),
        ] {
            out[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
        }
        for (offset, value) in [
            (56, binding.request_sequence),
            (64, binding.trace),
            (80, loss),
            (224, counter),
            (232, frequency),
        ] {
            out[offset..offset + 8].copy_from_slice(&value.to_le_bytes());
        }
        out[96..128].copy_from_slice(&dso);
        out[128..160].copy_from_slice(&gtk);
        out[160..192].copy_from_slice(&binding.scope);
        out[192..224].copy_from_slice(&Sha256::digest(&self.body));
        out.extend_from_slice(&self.body);
        let digest = Sha256::digest(&out);
        out.extend_from_slice(&digest);
        Some(out)
    }
}

pub struct View<'a> {
    pub binding: Binding,
    pub flags: u32,
    pub quality: u32,
    pub ring_loss: u64,
    pub record_count: u32,
    pub body: &'a [u8],
}
impl<'a> View<'a> {
    pub fn decode(bytes: &'a [u8]) -> Option<Self> {
        if !(HEADER_BYTES + 32..=MAX_BYTES).contains(&bytes.len())
            || &bytes[..8] != b"KCSCAP01"
            || bytes[8..10] != 1u16.to_le_bytes()
            || bytes[10..12] != (HEADER_BYTES as u16).to_le_bytes()
            || bytes[240..256].iter().any(|b| *b != 0)
        {
            return None;
        }
        let u32_at = |o| Some(u32::from_le_bytes(bytes.get(o..o + 4)?.try_into().ok()?));
        let u64_at = |o| Some(u64::from_le_bytes(bytes.get(o..o + 8)?.try_into().ok()?));
        let body = &bytes[HEADER_BYTES..bytes.len() - 32];
        let v = Self {
            binding: Binding {
                run: bytes[16..48].try_into().ok()?,
                pid: u32_at(48)?,
                generation: u32_at(52)?,
                request_sequence: u64_at(56)?,
                trace: u64_at(64)?,
                scope: bytes[160..192].try_into().ok()?,
            },
            flags: u32_at(72)?,
            quality: u32_at(76)?,
            ring_loss: u64_at(80)?,
            record_count: u32_at(88)?,
            body,
        };
        if !v.binding.valid()
            || u32_at(12)? as usize != bytes.len()
            || u32_at(92)? as usize != body.len()
            || v.flags & !31 != 0
            || v.flags & 7 != 7
            || (v.flags & PRODUCER_CLOSED != 0 && v.flags & EMPTY_AT_FREEZE == 0)
            || v.quality & !7 != 0
            || v.record_count > MAX_RECORDS
            || u64_at(224)? == 0
            || u64_at(232)? == 0
            || bytes[96..128] == [0; 32]
            || bytes[128..160] == [0; 32]
            || Sha256::digest(body).as_slice() != &bytes[192..224]
            || Sha256::digest(&bytes[..bytes.len() - 32]).as_slice() != &bytes[bytes.len() - 32..]
        {
            return None;
        }
        let mut rest = body;
        for _ in 0..v.record_count {
            let len = u32::from_le_bytes(rest.get(..4)?.try_into().ok()?) as usize;
            if !(1..=2048).contains(&len) {
                return None;
            }
            rest = rest.get(4 + len..)?;
        }
        rest.is_empty().then_some(v)
    }
}
