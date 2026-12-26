//! Closed 39-record interaction12 transport on the existing two input pages.
//! READY/OPEN are shared primitive data; every subsequent digest has a distinct
//! domain. The selected profile must still validate each typed payload. These
//! bytes confer no mapping, input, rendering, retirement or acceptance authority.
extern crate alloc;
use abi::proof::Digest256;
use core::sync::atomic::{AtomicU64, Ordering};
use sha2::{Digest, Sha256};

#[cfg(not(target_arch = "wasm32"))]
pub use crate::input_target_window::BASE;
pub use crate::input_target_window::{
    ARMED, CONTROL_ACK_OFFSET, FAILED, FRAME, INPUT, MAX_PAYLOAD, OPEN, PARENT_CLOSED, READY,
    STOPPED,
};
pub use crate::input_target_window::{
    Failure, FrameV1, Input, ParentClosed, Ready, Scope, Stopped, initialize_page, pages_digest,
    publish_challenge, read_ack, read_challenge,
};
pub type Record = RecordV1;
pub unsafe fn publish_ack(base: usize, record: &RecordV1) -> Result<(), ()> {
    if base == 0 || base % 4096 != 0 || record.encode().is_none() {
        return Err(());
    }
    let marker =
        unsafe { &*((base + crate::input_target_window::CONTROL_ACK_OFFSET) as *const AtomicU64) };
    if marker.load(Ordering::Acquire).checked_add(1) != Some(record.sequence) {
        return Err(());
    }
    for (i, value) in record.digest.0.iter().enumerate() {
        unsafe {
            core::ptr::write_volatile(
                (base + crate::input_target_window::CONTROL_ACK_OFFSET + 8 + i) as *mut u8,
                *value,
            );
        }
    }
    marker.store(record.sequence, Ordering::Release);
    Ok(())
}
pub const TIMING: u32 = 9;
pub const EVENT_ID: u32 = 0x0042_0012;
pub const FINAL_SEQUENCE: u64 = 39;
pub const STOPPED_SEQUENCE: u64 = 38;
pub const ARMED_SEQUENCE: u64 = 4;
const BODY: usize = 64;

pub const fn input_sequence(cycle: u32) -> Option<u64> {
    if cycle >= 1 && cycle <= 11 {
        Some(cycle as u64 * 3 + 2)
    } else {
        None
    }
}
pub const fn frame_sequence(ordinal: u32) -> Option<u64> {
    if ordinal == 1 {
        Some(3)
    } else if ordinal >= 2 && ordinal <= 12 {
        Some((ordinal as u64 - 1) * 3 + 3)
    } else {
        None
    }
}
pub const fn timing_sequence(cycle: u32) -> Option<u64> {
    if cycle >= 1 && cycle <= 11 {
        Some(cycle as u64 * 3 + 4)
    } else {
        None
    }
}
pub const fn kind_at(sequence: u64) -> Option<u32> {
    match sequence {
        1 => Some(READY),
        2 => Some(OPEN),
        3 => Some(FRAME),
        4 => Some(ARMED),
        5..=37 => Some(match (sequence - 5) % 3 {
            0 => INPUT,
            1 => FRAME,
            _ => TIMING,
        }),
        38 => Some(STOPPED),
        39 => Some(PARENT_CLOSED),
        _ => None,
    }
}
fn kind_valid(sequence: u64, kind: u32) -> bool {
    kind_at(sequence).is_some_and(|expected| kind == expected || kind == FAILED)
}
pub fn record_digest(sequence: u64, kind: u32, payload: &[u8]) -> Digest256 {
    if (sequence, kind) == (1, READY) || (sequence, kind) == (2, OPEN) {
        return crate::input_target_window::record_digest(sequence, kind, payload);
    }
    let mut hash = Sha256::new();
    hash.update(b"Kagiroi.MacGraphics.Interaction12.Record.V1\0");
    hash.update(crate::mac_graphics_interaction::plan_digest().0);
    hash.update(sequence.to_le_bytes());
    hash.update(kind.to_le_bytes());
    hash.update((payload.len() as u32).to_le_bytes());
    hash.update(payload);
    Digest256(hash.finalize().into())
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RecordV1 {
    pub sequence: u64,
    pub kind: u32,
    pub length: usize,
    pub digest: Digest256,
    pub payload: [u8; MAX_PAYLOAD],
}
impl RecordV1 {
    pub fn encode(&self) -> Option<alloc::vec::Vec<u8>> {
        if self.length > MAX_PAYLOAD
            || !kind_valid(self.sequence, self.kind)
            || self.digest != record_digest(self.sequence, self.kind, &self.payload[..self.length])
        {
            return None;
        }
        let mut bytes = alloc::vec::Vec::new();
        bytes.try_reserve_exact(48 + self.length).ok()?;
        bytes.resize(48 + self.length, 0);
        bytes[..8].copy_from_slice(&self.sequence.to_le_bytes());
        bytes[8..12].copy_from_slice(&self.kind.to_le_bytes());
        bytes[12..16].copy_from_slice(&(self.length as u32).to_le_bytes());
        bytes[16..48].copy_from_slice(&self.digest.0);
        bytes[48..].copy_from_slice(&self.payload[..self.length]);
        Some(bytes)
    }
    pub fn decode(bytes: &[u8]) -> Option<Self> {
        if bytes.len() < 48 {
            return None;
        }
        let sequence = u64::from_le_bytes(bytes[..8].try_into().ok()?);
        let kind = u32::from_le_bytes(bytes[8..12].try_into().ok()?);
        let length = u32::from_le_bytes(bytes[12..16].try_into().ok()?) as usize;
        if length > MAX_PAYLOAD || bytes.len() != 48 + length || !kind_valid(sequence, kind) {
            return None;
        }
        let mut record = Self {
            sequence,
            kind,
            length,
            digest: Digest256(bytes[16..48].try_into().ok()?),
            payload: [0; MAX_PAYLOAD],
        };
        record.payload[..length].copy_from_slice(&bytes[48..]);
        (record.digest == record_digest(sequence, kind, &record.payload[..length]))
            .then_some(record)
    }
}
/// Caller retains the exact existing mapped page for this complete operation.
pub unsafe fn read_record(base: usize, expected: u64) -> Result<Option<RecordV1>, ()> {
    if base == 0 || base % 4096 != 0 || kind_at(expected).is_none() {
        return Err(());
    }
    let publication = unsafe { &*(base as *const AtomicU64) };
    let sequence = publication.load(Ordering::Acquire);
    if sequence == 0 || sequence == expected - 1 {
        return Ok(None);
    }
    if sequence != expected {
        return Err(());
    }
    let kind = unsafe { core::ptr::read_volatile((base + 8) as *const u32) };
    let length = unsafe { core::ptr::read_volatile((base + 12) as *const u32) } as usize;
    if !kind_valid(sequence, kind) || length > MAX_PAYLOAD {
        return Err(());
    }
    let mut record = RecordV1 {
        sequence,
        kind,
        length,
        digest: Digest256::zero(),
        payload: [0; MAX_PAYLOAD],
    };
    for i in 0..32 {
        record.digest.0[i] = unsafe { core::ptr::read_volatile((base + 16 + i) as *const u8) };
    }
    for i in 0..length {
        record.payload[i] = unsafe { core::ptr::read_volatile((base + BODY + i) as *const u8) };
    }
    if publication.load(Ordering::Acquire) != sequence
        || record.digest != record_digest(sequence, kind, &record.payload[..length])
    {
        return Err(());
    }
    Ok(Some(record))
}
pub unsafe fn publish_record(
    base: usize,
    sequence: u64,
    kind: u32,
    payload: &[u8],
    previous: Option<(u64, Digest256)>,
) -> Result<Digest256, ()> {
    if base == 0 || base % 4096 != 0 || payload.len() > MAX_PAYLOAD || !kind_valid(sequence, kind) {
        return Err(());
    }
    let publication = unsafe { &*(base as *const AtomicU64) };
    if publication.load(Ordering::Acquire) != sequence - 1
        || previous.map(|v| v.0) != sequence.checked_sub(1).filter(|v| *v != 0)
    {
        return Err(());
    }
    if let Some((prior_sequence, prior_digest)) = previous {
        let prior = unsafe { read_record(base, prior_sequence) }?.ok_or(())?;
        if prior.digest != prior_digest {
            return Err(());
        }
    }
    let digest = record_digest(sequence, kind, payload);
    unsafe {
        core::ptr::write_volatile((base + 8) as *mut u32, kind);
        core::ptr::write_volatile((base + 12) as *mut u32, payload.len() as u32);
    }
    for (i, value) in digest.0.iter().enumerate() {
        unsafe {
            core::ptr::write_volatile((base + 16 + i) as *mut u8, *value);
        }
    }
    for (i, value) in payload.iter().enumerate() {
        unsafe {
            core::ptr::write_volatile((base + BODY + i) as *mut u8, *value);
        }
    }
    publication.store(sequence, Ordering::Release);
    Ok(digest)
}
pub unsafe fn mark_ack_consumed(base: usize, sequence: u64, digest: Digest256) -> Result<(), ()> {
    let record = unsafe { read_record(base, sequence) }?.ok_or(())?;
    if record.digest != digest {
        return Err(());
    }
    let cursor = unsafe { &*((base + 48) as *const AtomicU64) };
    if cursor.load(Ordering::Acquire).checked_add(1) != Some(sequence) {
        return Err(());
    }
    cursor.store(sequence, Ordering::Release);
    Ok(())
}
pub unsafe fn read_ack_consumed(base: usize, expected: u64) -> Result<bool, ()> {
    if base == 0 || base % 4096 != 0 || kind_at(expected).is_none() {
        return Err(());
    }
    let cursor = unsafe { &*((base + 48) as *const AtomicU64) }.load(Ordering::Acquire);
    if cursor > expected {
        return Err(());
    }
    Ok(cursor == expected)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[repr(C, align(4096))]
    struct Page([u8; 4096]);

    #[test]
    fn closed_order_has_twelve_frames_and_eleven_input_timing_pairs() {
        assert_eq!((1..=39).filter(|s| kind_at(*s) == Some(FRAME)).count(), 12);
        assert_eq!((1..=39).filter(|s| kind_at(*s) == Some(INPUT)).count(), 11);
        assert_eq!((1..=39).filter(|s| kind_at(*s) == Some(TIMING)).count(), 11);
        for c in 1..=11 {
            assert_eq!(kind_at(input_sequence(c).unwrap()), Some(INPUT));
            assert_eq!(kind_at(frame_sequence(c + 1).unwrap()), Some(FRAME));
            assert_eq!(kind_at(timing_sequence(c).unwrap()), Some(TIMING));
        }
        assert_eq!(frame_sequence(1), Some(3));
        assert_eq!(kind_at(38), Some(STOPPED));
        assert_eq!(kind_at(39), Some(PARENT_CLOSED));
        assert_eq!(kind_at(0), None);
        assert_eq!(kind_at(40), None);
        assert_eq!(input_sequence(12), None);
        assert_eq!(frame_sequence(13), None);
    }

    #[test]
    fn old_frame_domain_is_rejected_and_shared_ready_is_explicit() {
        let mut record = RecordV1 {
            sequence: 3,
            kind: FRAME,
            length: 4,
            digest: Digest256::zero(),
            payload: [0; MAX_PAYLOAD],
        };
        record.payload[..4].copy_from_slice(b"KIGF");
        record.digest = record_digest(3, FRAME, &record.payload[..4]);
        let bytes = record.encode().unwrap();
        assert!(crate::input_target_window::Record::decode(&bytes).is_none());
        assert!(RecordV1::decode(&bytes).is_some());
        let mut old = bytes.clone();
        old[16..48]
            .copy_from_slice(&crate::input_target_window::record_digest(3, FRAME, b"KIGF").0);
        assert!(RecordV1::decode(&old).is_none());
        assert_eq!(
            record_digest(1, READY, b"shared primitive"),
            crate::input_target_window::record_digest(1, READY, b"shared primitive")
        );
    }

    #[test]
    fn mailbox_keeps_real_monotonic_ack_prefix_through_final_without_reset() {
        let mut page = alloc::boxed::Box::new(Page([0; 4096]));
        let base = page.0.as_mut_ptr() as usize;
        let mut previous = None;
        for sequence in 1..=39 {
            let kind = kind_at(sequence).unwrap();
            let digest =
                unsafe { publish_record(base, sequence, kind, &sequence.to_le_bytes(), previous) }
                    .unwrap();
            let record = unsafe { read_record(base, sequence) }.unwrap().unwrap();
            assert_eq!(record.digest, digest);
            assert!(!unsafe { read_ack_consumed(base, sequence) }.unwrap());
            unsafe { mark_ack_consumed(base, sequence, digest) }.unwrap();
            assert!(unsafe { read_ack_consumed(base, sequence) }.unwrap());
            assert!(unsafe { mark_ack_consumed(base, sequence, digest) }.is_err());
            assert!(unsafe { publish_record(base, sequence, kind, b"replay", previous) }.is_err());
            previous = Some((sequence, digest));
        }
        assert!(unsafe { read_record(base, 40) }.is_err());
        assert!(unsafe { read_ack_consumed(base, 40) }.is_err());
    }

    #[test]
    fn wrong_kind_extra_bytes_and_mixed_prefix_cannot_be_encoded() {
        let mut record = RecordV1 {
            sequence: 5,
            kind: INPUT,
            length: 2,
            digest: record_digest(5, INPUT, b"ok"),
            payload: [0; MAX_PAYLOAD],
        };
        record.payload[..2].copy_from_slice(b"ok");
        let bytes = record.encode().unwrap();
        assert!(RecordV1::decode(&bytes[..bytes.len() - 1]).is_none());
        let mut extra = bytes.clone();
        extra.push(0);
        assert!(RecordV1::decode(&extra).is_none());
        record.kind = STOPPED;
        record.digest = record_digest(5, STOPPED, b"ok");
        assert!(record.encode().is_none());
        record.kind = INPUT;
        record.digest = crate::input_target_window::record_digest(5, INPUT, b"ok");
        assert!(record.encode().is_none());
    }
}
