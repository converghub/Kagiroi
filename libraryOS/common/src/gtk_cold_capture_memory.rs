//! One canonical fixed prefix storage for tail and stopped recovery.
use super::*;
use core::{
    cell::UnsafeCell,
    sync::atomic::{AtomicU64, Ordering, fence},
};

pub const MEMORY_SYMBOL: &str = "KAGIROI_GTK_COLD_CAPTURE_PREFIX_V1";
pub const MEMORY_HEADER: usize = 4096;
pub const MEMORY_BYTES: usize = MEMORY_HEADER + MAX_BODY_BYTES;
pub const MEMORY_CONFIG_OFFSET: usize = 320;
const CAPTURE: usize = 64;

#[repr(C, align(4096))]
pub struct PrefixMemory {
    publication: AtomicU64,
    bytes: UnsafeCell<[u8; MEMORY_BYTES - 8]>,
}
const _: () = {
    assert!(core::mem::size_of::<PrefixMemory>() == MEMORY_BYTES);
    assert!(core::mem::align_of::<PrefixMemory>() == 4096);
    assert!(core::mem::offset_of!(PrefixMemory, publication) == 0);
    assert!(core::mem::offset_of!(PrefixMemory, bytes) == 8);
};
unsafe impl Sync for PrefixMemory {}
impl Default for PrefixMemory {
    fn default() -> Self {
        Self::new()
    }
}
impl PrefixMemory {
    pub const fn new() -> Self {
        Self {
            publication: AtomicU64::new(0),
            bytes: UnsafeCell::new([0; MEMORY_BYTES - 8]),
        }
    }
    fn edit<T>(&self, body: impl FnOnce(&mut [u8]) -> T) -> Option<T> {
        let before = self.publication.load(Ordering::Acquire);
        if before & 1 != 0
            || before > u64::MAX - 2
            || self
                .publication
                .compare_exchange(before, before + 1, Ordering::AcqRel, Ordering::Acquire)
                .is_err()
        {
            return None;
        }
        // Seqlock writer: the odd revision is ordered before every body store.
        fence(Ordering::Release);
        // This guard is the only access to guest storage; no writer waits or
        // retries. The owning task separately serializes all lifecycle calls.
        let result = body(unsafe { &mut *self.bytes.get() });
        self.publication.store(before + 2, Ordering::Release);
        Some(result)
    }
    pub fn begin(
        &self,
        run: [u8; 32],
        config: crate::control_retirement_transport::Config,
        dso: [u8; 32],
        gtk: [u8; 32],
    ) -> bool {
        let Some(configuration) = config.encode() else {
            return false;
        };
        let scope = config.scope.0;
        self.edit(|b| {
            if b[..8].iter().any(|v| *v != 0) || run == [0; 32] || scope == [0; 32] {
                return false;
            }
            b[..8].copy_from_slice(b"KCSMEM01");
            b[8..12].copy_from_slice(&1u32.to_le_bytes());
            b[12..16].copy_from_slice(&(MEMORY_HEADER as u32).to_le_bytes());
            b[MEMORY_CONFIG_OFFSET - 8..MEMORY_CONFIG_OFFSET - 8 + configuration.len()]
                .copy_from_slice(&configuration);
            let h = &mut b[CAPTURE - 8..CAPTURE - 8 + HEADER_BYTES];
            h[..8].copy_from_slice(b"KCSRAW01");
            h[8..10].copy_from_slice(&1u16.to_le_bytes());
            h[10..12].copy_from_slice(&(HEADER_BYTES as u16).to_le_bytes());
            h[16..48].copy_from_slice(&run);
            h[72..76].copy_from_slice(&REGISTERED.to_le_bytes());
            h[96..128].copy_from_slice(&dso);
            h[128..160].copy_from_slice(&gtk);
            h[160..192].copy_from_slice(&scope);
            true
        })
        .unwrap_or(false)
    }
    pub fn bind(&self, key: Binding) -> bool {
        self.edit(|b| {
            let h = &mut b[CAPTURE - 8..CAPTURE - 8 + HEADER_BYTES];
            if !key.valid()
                || h[16..48] != key.run
                || h[160..192] != key.scope
                || u32::from_le_bytes(h[72..76].try_into().unwrap()) & !EMPTY_AT_FREEZE
                    != REGISTERED
            {
                return false;
            }
            let flags = u32::from_le_bytes(h[72..76].try_into().unwrap()) | BOUND;
            for (o, v) in [(48, key.pid), (52, key.generation), (72, flags)] {
                h[o..o + 4].copy_from_slice(&v.to_le_bytes());
            }
            h[56..64].copy_from_slice(&key.request_sequence.to_le_bytes());
            h[64..72].copy_from_slice(&key.trace.to_le_bytes());
            true
        })
        .unwrap_or(false)
    }
    pub fn invalidate(&self) {
        self.publication.fetch_or(1, Ordering::AcqRel);
    }
    pub fn batch(&self) -> Option<Batch<'_>> {
        let before = self.publication.load(Ordering::Acquire);
        if before & 1 != 0
            || before > u64::MAX - 2
            || self
                .publication
                .compare_exchange(before, before + 1, Ordering::AcqRel, Ordering::Acquire)
                .is_err()
        {
            return None;
        }
        // Seqlock writer: the odd revision is ordered before every body store.
        fence(Ordering::Release);
        Some(Batch {
            memory: self,
            bytes: unsafe { &mut *self.bytes.get() },
            next: before + 2,
        })
    }
    /// One raw-counter sample belongs to the complete batch's frontier.
    /// A stopped odd publication is unavailable, never a zero-record success.
    pub fn observed(&self, empty: bool, loss: u64, counter: u64, frequency: u64) -> bool {
        if let Some(batch) = self.batch() {
            batch.finish(empty, loss, counter, frequency);
            true
        } else {
            false
        }
    }
    pub fn freeze(&self) -> Option<Vec<u8>> {
        encode_memory(&self.diagnostic_copy()?, true)
    }
    /// Finite copy after measurement, also used by native RAM-reader fixtures.
    /// An in-progress or invalid publication cannot become an empty snapshot.
    fn diagnostic_copy(&self) -> Option<Vec<u8>> {
        self.edit(|b| {
            let before = self.publication.load(Ordering::Relaxed);
            let header = &b[CAPTURE - 8..CAPTURE - 8 + HEADER_BYTES];
            let length = u32::from_le_bytes(header[92..96].try_into().unwrap()) as usize;
            if length > MAX_BODY_BYTES {
                return None;
            }
            let mut bytes = Vec::new();
            bytes.try_reserve_exact(MEMORY_HEADER + length).ok()?;
            bytes.resize(MEMORY_HEADER + length, 0);
            bytes[..8].copy_from_slice(&(before + 1).to_le_bytes());
            bytes[8..].copy_from_slice(&b[..MEMORY_HEADER - 8 + length]);
            Some(bytes)
        })?
    }
}
/// Dropping before finish deliberately leaves publication odd. No later
/// writer repairs that failure or retroactively supplies a guest timestamp.
pub struct Batch<'a> {
    memory: &'a PrefixMemory,
    bytes: &'a mut [u8],
    next: u64,
}
impl Batch<'_> {
    pub fn record(&mut self, bytes: &[u8]) {
        let b = &mut self.bytes;
        let h = &b[CAPTURE - 8..CAPTURE - 8 + HEADER_BYTES];
        let length = u32::from_le_bytes(h[92..96].try_into().unwrap()) as usize;
        let count = u32::from_le_bytes(h[88..92].try_into().unwrap());
        let mut quality = u32::from_le_bytes(h[76..80].try_into().unwrap());
        if bytes.is_empty() || bytes.len() > 2048 {
            quality |= Q_WRITE_SHAPE;
        } else if count >= MAX_RECORDS
            || length
                .checked_add(4 + bytes.len())
                .is_none_or(|n| n > MAX_BODY_BYTES)
        {
            quality |= Q_OVERFLOW;
        } else {
            let at = MEMORY_HEADER - 8 + length;
            b[at..at + 4].copy_from_slice(&(bytes.len() as u32).to_le_bytes());
            b[at + 4..at + 4 + bytes.len()].copy_from_slice(bytes);
            let h = &mut b[CAPTURE - 8..CAPTURE - 8 + HEADER_BYTES];
            h[88..92].copy_from_slice(&(count + 1).to_le_bytes());
            h[92..96].copy_from_slice(&((length + 4 + bytes.len()) as u32).to_le_bytes());
        }
        b[CAPTURE - 8 + 76..CAPTURE - 8 + 80].copy_from_slice(&quality.to_le_bytes());
    }
    pub fn finish(self, empty: bool, loss: u64, counter: u64, frequency: u64) {
        let b = self.bytes;
        let h = &mut b[CAPTURE - 8..CAPTURE - 8 + HEADER_BYTES];
        let flags = u32::from_le_bytes(h[72..76].try_into().unwrap()) & !EMPTY_AT_FREEZE;
        h[72..76].copy_from_slice(&(flags | if empty { EMPTY_AT_FREEZE } else { 0 }).to_le_bytes());
        h[80..88].copy_from_slice(&loss.to_le_bytes());
        h[224..232].copy_from_slice(&counter.to_le_bytes());
        h[232..240].copy_from_slice(&frequency.to_le_bytes());
        self.memory.publication.store(self.next, Ordering::Release);
    }
}
pub fn memory_body_length(header: &[u8]) -> Option<usize> {
    if header.len() != MEMORY_HEADER
        || u64::from_le_bytes(header[..8].try_into().ok()?) == 0
        || u64::from_le_bytes(header[..8].try_into().ok()?) & 1 != 0
        || &header[8..16] != b"KCSMEM01"
        || header[16..20] != 1u32.to_le_bytes()
        || header[20..24] != (MEMORY_HEADER as u32).to_le_bytes()
        || header[24..CAPTURE].iter().any(|v| *v != 0)
        || header[MEMORY_CONFIG_OFFSET + crate::control_retirement_transport::CONFIG_BYTES..]
            .iter()
            .any(|v| *v != 0)
    {
        return None;
    }
    let h = &header[CAPTURE..CAPTURE + HEADER_BYTES];
    let config = crate::control_retirement_transport::Config::decode(
        &header[MEMORY_CONFIG_OFFSET
            ..MEMORY_CONFIG_OFFSET + crate::control_retirement_transport::CONFIG_BYTES],
    )?;
    if config.scope.0 != h[160..192] {
        return None;
    }
    if &h[..8] != b"KCSRAW01"
        || h[8..10] != 1u16.to_le_bytes()
        || h[10..12] != (HEADER_BYTES as u16).to_le_bytes()
        || h[12..16]
            .iter()
            .chain(h[192..224].iter())
            .chain(h[240..].iter())
            .any(|v| *v != 0)
    {
        return None;
    }
    let len = u32::from_le_bytes(h[92..96].try_into().ok()?) as usize;
    (len <= MAX_BODY_BYTES).then_some(len)
}
/// The counter is the last guest prefix publication, never the host pause
/// instant. Recovery cannot invent a later guest timestamp or missing scope.
pub fn recover_memory(bytes: &[u8]) -> Option<Vec<u8>> {
    encode_memory(bytes, false)
}
fn encode_memory(bytes: &[u8], current_empty_observed: bool) -> Option<Vec<u8>> {
    let length = memory_body_length(bytes.get(..MEMORY_HEADER)?)?;
    if bytes.len() != MEMORY_HEADER + length {
        return None;
    }
    let h = &bytes[CAPTURE..CAPTURE + HEADER_BYTES];
    let u32_at = |o| Some(u32::from_le_bytes(h.get(o..o + 4)?.try_into().ok()?));
    let u64_at = |o| Some(u64::from_le_bytes(h.get(o..o + 8)?.try_into().ok()?));
    let flags = u32_at(72)?;
    if flags & !(REGISTERED | BOUND | EMPTY_AT_FREEZE) != 0 || flags & (REGISTERED | BOUND) != 3 {
        return None;
    }
    let binding = Binding {
        run: h[16..48].try_into().ok()?,
        pid: u32_at(48)?,
        generation: u32_at(52)?,
        request_sequence: u64_at(56)?,
        trace: u64_at(64)?,
        scope: h[160..192].try_into().ok()?,
    };
    let mut body = Vec::new();
    body.try_reserve_exact(length).ok()?;
    body.extend_from_slice(&bytes[MEMORY_HEADER..]);
    let mut prefix = Prefix {
        body,
        count: u32_at(88)?,
        quality: u32_at(76)?,
        frozen: false,
    };
    // Last publication's empty observation may be stale when the host pauses
    // a live producer. Only the normal owner can claim the current ring empty.
    let flags = if current_empty_observed {
        flags
    } else {
        flags & !EMPTY_AT_FREEZE
    };
    let result = prefix.freeze(
        binding,
        flags | FROZEN_PREFIX,
        u64_at(80)?,
        u64_at(224)?,
        u64_at(232)?,
        h[96..128].try_into().ok()?,
        h[128..160].try_into().ok()?,
    )?;
    View::decode(&result)?;
    Some(result)
}
