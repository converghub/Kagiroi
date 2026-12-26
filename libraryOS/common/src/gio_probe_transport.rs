//! GIO-only bounded duplex pages. Packets are data, never launch authority.
extern crate alloc;
use crate::gio_probe as g;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicU32, AtomicU64, Ordering, fence};

pub const PAGE_BYTES: usize = 4096;
pub const HEADER_BYTES: usize = 160;
const CONSUMED_OFFSET: usize = 4080;
const PUBLICATION_OFFSET: usize = 4088;
pub const EVENT_ID: u32 = 0x0042_0020;
pub const SEED: u32 = 1;
pub const SNAPSHOT_ACK: u32 = 2;
pub const ACCEPTED: u32 = 3;
pub const CHUNK: u32 = 4;
// Host command data uses only the already Kernel-granted external-writer
// Records consumer page. Region 6 is Kernel authority and is never writable.
pub const HOST_CONTROL_REGION: usize = 2;
const HOST_STATIC_OFFSET: usize = 128;
const HOST_STATIC_BYTES: usize = 128;
pub const HOST_COMMAND_OFFSET: usize = 2048;
pub const HOST_COMMAND_SLOT_BYTES: usize = 1024;
pub const HOST_PUBLICATION_OFFSET: usize = 4088;
const HOST_COMMAND_MAX_BYTES: usize = HEADER_BYTES + g::SpecSeedV1::BYTES;
const _: () = assert!(HOST_COMMAND_MAX_BYTES <= HOST_COMMAND_SLOT_BYTES);
// Fixed page layout: packets never reach the consumed/publication cells, the
// host sidecar regions are disjoint and ordered, and the atomic cells that
// read_host_record_consumer excludes from its byte copy are exactly 4..64 and
// 76..HOST_PUBLICATION_OFFSET around the split-ring cursor/loss words.
const _: () = {
    use crate::artifact_stream as a;
    assert!(HEADER_BYTES + g::ChunkV1::MAX_BYTES <= CONSUMED_OFFSET);
    assert!(CONSUMED_OFFSET + 8 == PUBLICATION_OFFSET);
    assert!(PUBLICATION_OFFSET + 8 == PAGE_BYTES);
    assert!(HOST_PUBLICATION_OFFSET + 8 == PAGE_BYTES);
    assert!(a::ARTIFACT_STREAM_SPLIT_HEADER_BYTES_V2 <= HOST_STATIC_OFFSET);
    assert!(HOST_STATIC_OFFSET + HOST_STATIC_BYTES <= HOST_COMMAND_OFFSET);
    assert!(HOST_COMMAND_OFFSET + HOST_COMMAND_SLOT_BYTES <= HOST_PUBLICATION_OFFSET);
    assert!(a::ARTIFACT_STREAM_SPLIT_CURSOR_OFFSET_V2 == 64);
    assert!(a::ARTIFACT_STREAM_SPLIT_LOSS_OFFSET_V2 == 72);
};

/// Every raw-address API below requires the caller's page-aligned mapping.
/// A null or unaligned base is rejected before any atomic cell is formed.
fn page_base(base: usize) -> bool {
    base != 0 && base % PAGE_BYTES == 0
}

fn host_static(
    binding: crate::artifact_stream::ArtifactStreamSplitRingBindingV2,
) -> [u8; HOST_STATIC_BYTES] {
    let mut bytes = [0; HOST_STATIC_BYTES];
    bytes[..8].copy_from_slice(b"KGGIORC1");
    bytes[8..10].copy_from_slice(&1u16.to_le_bytes());
    bytes[10..12].copy_from_slice(&(HOST_STATIC_BYTES as u16).to_le_bytes());
    bytes[12..16].copy_from_slice(&(PAGE_BYTES as u32).to_le_bytes());
    bytes[16..24].copy_from_slice(&binding.export_generation.to_le_bytes());
    bytes[24..56].copy_from_slice(binding.export_identity_digest.as_bytes());
    for (offset, value) in [
        (56, HOST_COMMAND_OFFSET),
        (60, HOST_COMMAND_SLOT_BYTES),
        (64, HOST_PUBLICATION_OFFSET),
        (
            68,
            crate::artifact_stream::ARTIFACT_STREAM_SPLIT_HEADER_BYTES_V2,
        ),
    ] {
        bytes[offset..offset + 4].copy_from_slice(&(value as u32).to_le_bytes());
    }
    let digest = g::digest(&bytes);
    bytes[72..104].copy_from_slice(&digest);
    bytes
}

/// A validated GIO composite page supplies a canonical ring-only view.
/// Ordinary V2 still rejects this physical page's nonzero sidecar tail.
pub struct HostRecordConsumerV1 {
    canonical: [u8; PAGE_BYTES],
    command: Option<Packet>,
    sequence: u64,
}
impl HostRecordConsumerV1 {
    pub fn validate(
        page: &[u8; PAGE_BYTES],
        binding: crate::artifact_stream::ArtifactStreamSplitRingBindingV2,
    ) -> Result<Self, crate::artifact_stream::ArtifactStreamSplitRingErrorV2> {
        use crate::artifact_stream::{self as a, ArtifactStreamSplitRingErrorV2 as E};
        if binding.kind != a::ArtifactStreamSplitRingKindV2::Records
            || page[HOST_STATIC_OFFSET..HOST_STATIC_OFFSET + HOST_STATIC_BYTES]
                != host_static(binding)
            || page[a::ARTIFACT_STREAM_SPLIT_HEADER_BYTES_V2..HOST_STATIC_OFFSET]
                .iter()
                .any(|v| *v != 0)
            || page[HOST_STATIC_OFFSET + HOST_STATIC_BYTES..HOST_COMMAND_OFFSET]
                .iter()
                .any(|v| *v != 0)
            || page[HOST_COMMAND_OFFSET + HOST_COMMAND_SLOT_BYTES..HOST_PUBLICATION_OFFSET]
                .iter()
                .any(|v| *v != 0)
        {
            return Err(E::InvalidEnvelope);
        }
        let publication = u64::from_le_bytes(page[HOST_PUBLICATION_OFFSET..].try_into().unwrap());
        if publication > 4 {
            return Err(E::InvalidEnvelope);
        }
        if publication & 1 != 0 {
            return Err(E::NotReady);
        }
        let slot = &page[HOST_COMMAND_OFFSET..HOST_COMMAND_OFFSET + HOST_COMMAND_SLOT_BYTES];
        let command = if publication == 0 {
            if slot.iter().any(|v| *v != 0) {
                return Err(E::InvalidEnvelope);
            }
            None
        } else {
            let len = u32::from_le_bytes(slot[12..16].try_into().unwrap()) as usize;
            if !(HEADER_BYTES..=HOST_COMMAND_MAX_BYTES).contains(&len)
                || slot[len..].iter().any(|v| *v != 0)
            {
                return Err(E::InvalidEnvelope);
            }
            let command = Packet::decode(&slot[..len]).ok_or(E::InvalidRecord)?;
            if command.export_generation != binding.export_generation
                || command.export_identity != binding.export_identity_digest.0
                || command.sequence != publication / 2
                || command.kind != if publication == 2 { SEED } else { SNAPSHOT_ACK }
            {
                return Err(E::WrongBinding);
            }
            Some(command)
        };
        let mut canonical = [0; PAGE_BYTES];
        canonical[..a::ARTIFACT_STREAM_SPLIT_HEADER_BYTES_V2]
            .copy_from_slice(&page[..a::ARTIFACT_STREAM_SPLIT_HEADER_BYTES_V2]);
        a::validate_split_ring_consumer_page_v2(&canonical, binding)?;
        Ok(Self {
            canonical,
            command,
            sequence: publication / 2,
        })
    }
    pub fn ring<'a>(
        &self,
        producer: &'a [u8],
        binding: crate::artifact_stream::ArtifactStreamSplitRingBindingV2,
    ) -> Result<
        crate::artifact_stream::ArtifactStreamSplitRingSnapshotV2<'a>,
        crate::artifact_stream::ArtifactStreamSplitRingErrorV2,
    > {
        crate::artifact_stream::ArtifactStreamSplitRingSnapshotV2::validate(
            producer,
            &self.canonical,
            binding,
        )
    }
    pub fn sequence(&self) -> u64 {
        self.sequence
    }
    pub fn command_after(&self, previous: u64) -> Result<Option<&Packet>, &'static str> {
        if self.sequence == previous {
            return Ok(None);
        }
        if previous.checked_add(1) != Some(self.sequence) {
            return Err("gio_host_command_sequence_gap_or_replay");
        }
        Ok(self.command.as_ref())
    }
}

pub fn initialize_host_record_consumer(
    page: &mut [u8; PAGE_BYTES],
    binding: crate::artifact_stream::ArtifactStreamSplitRingBindingV2,
) -> Result<(), crate::artifact_stream::ArtifactStreamSplitRingErrorV2> {
    use crate::artifact_stream::{self as a, ArtifactStreamSplitRingErrorV2 as E};
    if binding.kind != a::ArtifactStreamSplitRingKindV2::Records
        || page[a::ARTIFACT_STREAM_SPLIT_HEADER_BYTES_V2..]
            .iter()
            .any(|v| *v != 0)
    {
        return Err(E::AlreadyInitialized);
    }
    a::validate_split_ring_consumer_page_v2(page, binding)?;
    page[HOST_STATIC_OFFSET..HOST_STATIC_OFFSET + HOST_STATIC_BYTES]
        .copy_from_slice(&host_static(binding));
    HostRecordConsumerV1::validate(page, binding)?;
    Ok(())
}

pub fn host_command_slot(packet: &Packet) -> Option<[u8; HOST_COMMAND_SLOT_BYTES]> {
    if !matches!(
        (packet.sequence, packet.kind),
        (1, SEED) | (2, SNAPSHOT_ACK)
    ) {
        return None;
    }
    let bytes = packet.encode()?;
    if bytes.len() > HOST_COMMAND_MAX_BYTES {
        return None;
    }
    let mut slot = [0; HOST_COMMAND_SLOT_BYTES];
    slot[..bytes.len()].copy_from_slice(&bytes);
    Some(slot)
}

/// Caller owns a mapped GuestRO host-consumer page. Odd publication is a
/// known in-progress write; changed snapshots never yield a canonical view.
pub unsafe fn read_host_record_consumer(
    base: usize,
    binding: crate::artifact_stream::ArtifactStreamSplitRingBindingV2,
) -> Result<HostRecordConsumerV1, crate::artifact_stream::ArtifactStreamSplitRingErrorV2> {
    use crate::artifact_stream::ArtifactStreamSplitRingErrorV2 as E;
    if !page_base(base) {
        return Err(E::InvalidEnvelope);
    }
    let word = unsafe { &*((base + HOST_PUBLICATION_OFFSET) as *const AtomicU64) };
    let before = u64::from_le(word.load(Ordering::Acquire));
    if before & 1 != 0 {
        return Err(E::NotReady);
    }
    let magic_word = unsafe { &*(base as *const AtomicU32) };
    let cursor_word = unsafe {
        &*((base + crate::artifact_stream::ARTIFACT_STREAM_SPLIT_CURSOR_OFFSET_V2)
            as *const AtomicU64)
    };
    let loss_word = unsafe {
        &*((base + crate::artifact_stream::ARTIFACT_STREAM_SPLIT_LOSS_OFFSET_V2)
            as *const AtomicU32)
    };
    let magic = u32::from_le(magic_word.load(Ordering::Acquire));
    if magic == 0 {
        return Err(E::NotReady);
    }
    let cursor = u64::from_le(cursor_word.load(Ordering::Acquire));
    let loss = u32::from_le(loss_word.load(Ordering::Acquire));
    let mut bytes = [0; PAGE_BYTES];
    // Exclude aligned publication/cursor/loss cells from volatile byte reads.
    // Normal record-cursor progress is independent of the sidecar seqlock.
    for (start, end) in [(4, 64), (76, HOST_PUBLICATION_OFFSET)] {
        for (i, byte) in bytes.iter_mut().enumerate().take(end).skip(start) {
            *byte = unsafe { core::ptr::read_volatile((base + i) as *const u8) };
        }
    }
    bytes[..4].copy_from_slice(&magic.to_le_bytes());
    bytes[64..72].copy_from_slice(&cursor.to_le_bytes());
    bytes[72..76].copy_from_slice(&loss.to_le_bytes());
    bytes[HOST_PUBLICATION_OFFSET..].copy_from_slice(&before.to_le_bytes());
    // Seqlock reader: order the body reads before the publication re-read, so
    // a body torn by a concurrent odd write is always reported as NotReady.
    fence(Ordering::Acquire);
    if u64::from_le(word.load(Ordering::Acquire)) != before
        || u32::from_le(magic_word.load(Ordering::Acquire)) != magic
        || u32::from_le(loss_word.load(Ordering::Acquire)) != loss
    {
        return Err(E::NotReady);
    }
    HostRecordConsumerV1::validate(&bytes, binding)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Packet {
    pub sequence: u64,
    pub kind: u32,
    pub export_generation: u64,
    pub export_identity: [u8; 32],
    pub scope: [u8; 32],
    pub payload: Vec<u8>,
}
impl Packet {
    pub fn valid(&self) -> bool {
        if self.sequence == 0
            || self.export_generation == 0
            || self.export_identity == [0; 32]
            || self.scope == [0; 32]
        {
            return false;
        }
        match self.kind {
            SEED => {
                g::SpecSeedV1::decode(&self.payload).is_some_and(|v| v.scope_digest == self.scope)
            }
            SNAPSHOT_ACK => g::SnapshotReleasedV1::decode(&self.payload)
                .is_some_and(|v| v.scope_digest == self.scope),
            ACCEPTED => g::SpawnAcceptedV1::decode(&self.payload)
                .is_some_and(|v| v.spec.scope_digest == self.scope),
            CHUNK => {
                g::ChunkV1::decode(&self.payload).is_some_and(|v| v.scope_digest == self.scope)
            }
            _ => false,
        }
    }
    pub fn encode(&self) -> Option<Vec<u8>> {
        if !self.valid() {
            return None;
        }
        let mut out = alloc::vec![0;HEADER_BYTES+self.payload.len()];
        out[..8].copy_from_slice(b"KGPGTP01");
        out[8..10].copy_from_slice(&1u16.to_le_bytes());
        out[10..12].copy_from_slice(&(HEADER_BYTES as u16).to_le_bytes());
        let length = out.len() as u32;
        out[12..16].copy_from_slice(&length.to_le_bytes());
        out[16..24].copy_from_slice(&self.sequence.to_le_bytes());
        out[24..28].copy_from_slice(&self.kind.to_le_bytes());
        out[28..32].copy_from_slice(&(self.payload.len() as u32).to_le_bytes());
        out[32..40].copy_from_slice(&self.export_generation.to_le_bytes());
        out[40..72].copy_from_slice(&self.export_identity);
        out[72..104].copy_from_slice(&self.scope);
        out[HEADER_BYTES..].copy_from_slice(&self.payload);
        let digest = g::digest(&out);
        out[104..136].copy_from_slice(&digest);
        Some(out)
    }
    pub fn decode(bytes: &[u8]) -> Option<Self> {
        if bytes.len() < HEADER_BYTES
            || bytes.len() > HEADER_BYTES + g::ChunkV1::MAX_BYTES
            || &bytes[..8] != b"KGPGTP01"
            || bytes[8..10] != 1u16.to_le_bytes()
            || bytes[10..12] != (HEADER_BYTES as u16).to_le_bytes()
            || u32::from_le_bytes(bytes[12..16].try_into().ok()?) as usize != bytes.len()
            || u32::from_le_bytes(bytes[28..32].try_into().ok()?) as usize
                != bytes.len() - HEADER_BYTES
            || bytes[136..HEADER_BYTES].iter().any(|v| *v != 0)
        {
            return None;
        }
        let mut unsigned = bytes.to_vec();
        unsigned[104..136].fill(0);
        if bytes[104..136] != g::digest(&unsigned) {
            return None;
        }
        let value = Self {
            sequence: u64::from_le_bytes(bytes[16..24].try_into().ok()?),
            kind: u32::from_le_bytes(bytes[24..28].try_into().ok()?),
            export_generation: u64::from_le_bytes(bytes[32..40].try_into().ok()?),
            export_identity: bytes[40..72].try_into().ok()?,
            scope: bytes[72..104].try_into().ok()?,
            payload: bytes[HEADER_BYTES..].to_vec(),
        };
        value.valid().then_some(value)
    }
}

/// Caller owns an aligned mapped page and its single writer for the run.
/// A null or unaligned base is never fresh.
pub unsafe fn fresh(base: usize) -> bool {
    page_base(base)
        && (0..PAGE_BYTES)
            .all(|i| unsafe { core::ptr::read_volatile((base + i) as *const u8) } == 0)
}
pub unsafe fn publication(base: usize) -> Result<u64, &'static str> {
    if !page_base(base) {
        return Err("gio_port_page_invalid");
    }
    Ok(u64::from_le(
        unsafe { &*((base + PUBLICATION_OFFSET) as *const AtomicU64) }.load(Ordering::Acquire),
    ))
}
pub unsafe fn consumed(base: usize) -> Result<u64, &'static str> {
    if !page_base(base) {
        return Err("gio_port_page_invalid");
    }
    Ok(u64::from_le(
        unsafe { &*((base + CONSUMED_OFFSET) as *const AtomicU64) }.load(Ordering::Acquire),
    ))
}
pub unsafe fn publish(
    base: usize,
    peer: usize,
    previous: u64,
    packet: &Packet,
) -> Result<(), &'static str> {
    if !page_base(base) || !page_base(peer) {
        return Err("gio_port_page_invalid");
    }
    if base == peer
        || packet.sequence
            != previous
                .checked_add(1)
                .ok_or("gio_port_sequence_exhausted")?
        || unsafe { publication(base) }? != previous
        || unsafe { consumed(peer) }? != previous
    {
        return Err("gio_port_publication_replay_or_backpressure");
    }
    let bytes = packet.encode().ok_or("gio_port_packet_invalid")?;
    for (i, b) in bytes.iter().enumerate() {
        unsafe {
            core::ptr::write_volatile((base + i) as *mut u8, *b);
        }
    }
    unsafe { &*((base + PUBLICATION_OFFSET) as *const AtomicU64) }
        .store(packet.sequence.to_le(), Ordering::Release);
    Ok(())
}
/// A changing publication is a typed error, never an empty record.
pub unsafe fn read(base: usize, last: u64) -> Result<Option<Packet>, &'static str> {
    let sequence = unsafe { publication(base) }?;
    if sequence == last {
        return Ok(None);
    }
    if sequence != last.checked_add(1).ok_or("gio_port_sequence_exhausted")? {
        return Err("gio_port_sequence_gap");
    }
    let mut header = [0u8; HEADER_BYTES];
    for (i, b) in header.iter_mut().enumerate() {
        *b = unsafe { core::ptr::read_volatile((base + i) as *const u8) };
    }
    let size = u32::from_le_bytes(header[12..16].try_into().unwrap()) as usize;
    if !(HEADER_BYTES..=HEADER_BYTES + g::ChunkV1::MAX_BYTES).contains(&size) {
        return Err("gio_port_size_invalid");
    }
    let mut bytes = alloc::vec![0;size];
    bytes[..HEADER_BYTES].copy_from_slice(&header);
    for (i, b) in bytes.iter_mut().enumerate().skip(HEADER_BYTES) {
        *b = unsafe { core::ptr::read_volatile((base + i) as *const u8) };
    }
    // Order the packet byte reads before the publication re-read.
    fence(Ordering::Acquire);
    if unsafe { publication(base) }? != sequence {
        return Err("gio_port_publication_changed");
    }
    let packet = Packet::decode(&bytes).ok_or("gio_port_packet_invalid")?;
    if packet.sequence != sequence {
        return Err("gio_port_sequence_binding_invalid");
    }
    Ok(Some(packet))
}
/// Consume only after semantic validation and downstream durable ACK.
pub unsafe fn consume(
    base: usize,
    peer: usize,
    previous: u64,
    sequence: u64,
) -> Result<(), &'static str> {
    if !page_base(base) || !page_base(peer) {
        return Err("gio_port_page_invalid");
    }
    if base == peer
        || sequence
            != previous
                .checked_add(1)
                .ok_or("gio_port_sequence_exhausted")?
        || unsafe { consumed(base) }? != previous
        || unsafe { publication(peer) }? != sequence
    {
        return Err("gio_port_consumption_replay_or_unpublished");
    }
    unsafe { &*((base + CONSUMED_OFFSET) as *const AtomicU64) }
        .store(sequence.to_le(), Ordering::Release);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[repr(align(4096))]
    struct Page([u8; PAGE_BYTES]);
    fn seed() -> Packet {
        let seed = g::SpecSeedV1 {
            scope_digest: [1; 32],
            rootfs_digest: [2; 32],
            image_digest: [3; 32],
            layout_digest: [4; 32],
            observer_link_vaddr: 123,
            observer_bytes: 4096,
            observer_schema: g::OBSERVER_SCHEMA,
        };
        Packet {
            sequence: 1,
            kind: SEED,
            export_generation: 9,
            export_identity: [8; 32],
            scope: seed.scope_digest,
            payload: seed.encode().unwrap().to_vec(),
        }
    }
    fn host_fixture() -> (
        Page,
        crate::artifact_stream::ArtifactStreamSplitRingBindingV2,
    ) {
        use crate::artifact_stream as a;
        let mut page = Page([0; PAGE_BYTES]);
        let binding = a::ArtifactStreamSplitRingBindingV2 {
            kind: a::ArtifactStreamSplitRingKindV2::Records,
            export_generation: 9,
            export_identity_digest: abi::proof::Digest256::from_bytes([8; 32]),
        };
        a::init_split_ring_consumer_page_v2(&mut page.0, binding).unwrap();
        initialize_host_record_consumer(&mut page.0, binding).unwrap();
        (page, binding)
    }
    #[test]
    fn gio_host_sidecar_uses_external_region_and_rejects_corruption_foreign_export_and_replay() {
        use crate::artifact_stream as a;
        let request = crate::input_bootstrap_export::request();
        assert_eq!(
            request.regions[HOST_CONTROL_REGION].writer_domain,
            abi::initial_image_export::INITIAL_IMAGE_EXPORT_WRITER_EXTERNAL_V1
        );
        assert_eq!(
            request.regions[HOST_CONTROL_REGION].guest_perms,
            abi::mapping_lease::MAPPING_LEASE_PERM_READ
        );
        assert_eq!(
            request.regions[6].writer_domain,
            abi::initial_image_export::INITIAL_IMAGE_EXPORT_WRITER_KERNEL_V1
        );
        let mut authority = Page([0; PAGE_BYTES]);
        authority.0[..8].copy_from_slice(b"KGIEXP01");
        let authority_before = authority.0;
        let (mut page, binding) = host_fixture();
        assert!(a::validate_split_ring_consumer_page_v2(&page.0, binding).is_err());
        let packet = seed();
        page.0[HOST_PUBLICATION_OFFSET..].copy_from_slice(&1u64.to_le_bytes());
        assert!(matches!(
            HostRecordConsumerV1::validate(&page.0, binding),
            Err(a::ArtifactStreamSplitRingErrorV2::NotReady)
        ));
        page.0[HOST_COMMAND_OFFSET..HOST_COMMAND_OFFSET + HOST_COMMAND_SLOT_BYTES]
            .copy_from_slice(&host_command_slot(&packet).unwrap());
        page.0[HOST_PUBLICATION_OFFSET..].copy_from_slice(&2u64.to_le_bytes());
        let view = HostRecordConsumerV1::validate(&page.0, binding).unwrap();
        assert_eq!(view.command_after(0).unwrap(), Some(&packet));
        assert!(view.command_after(1).unwrap().is_none());
        assert!(view.command_after(2).is_err());
        for offset in [
            96,
            HOST_STATIC_OFFSET,
            HOST_STATIC_OFFSET + 16,
            256,
            HOST_COMMAND_OFFSET + 40,
            HOST_COMMAND_OFFSET + 104,
            HOST_COMMAND_OFFSET + 320,
            3072,
            4080,
        ] {
            let mut bad = page.0;
            bad[offset] ^= 1;
            assert!(
                HostRecordConsumerV1::validate(&bad, binding).is_err(),
                "offset={offset}"
            );
        }
        let mut wrong = binding;
        wrong.export_generation += 1;
        assert!(HostRecordConsumerV1::validate(&page.0, wrong).is_err());
        let mut replay = packet;
        replay.sequence = 2;
        assert!(host_command_slot(&replay).is_none());
        assert_eq!(authority.0, authority_before);
    }
    #[test]
    fn gio_host_sidecar_atomic_cursor_progress_does_not_tear_or_become_not_ready() {
        use std::sync::Arc;
        let (page, binding) = host_fixture();
        let page = Arc::new(page);
        let worker = Arc::clone(&page);
        let values = [0x0000_0001_ffff_fff8u64, 0x0000_0002_0000_0000];
        let write = std::thread::spawn(move || {
            let cursor = unsafe { &*(worker.0.as_ptr().add(64) as *const AtomicU64) };
            for i in 0..10000 {
                cursor.store(values[i & 1].to_le(), Ordering::Release);
            }
        });
        for _ in 0..1000 {
            let view =
                unsafe { read_host_record_consumer(page.0.as_ptr() as usize, binding) }.unwrap();
            let value = u64::from_le_bytes(view.canonical[64..72].try_into().unwrap());
            assert!(value == 0 || values.contains(&value));
        }
        write.join().unwrap();
    }
    #[test]
    fn null_or_unaligned_page_base_is_rejected_before_any_cell_access() {
        let mut page = Page([0; PAGE_BYTES]);
        let base = page.0.as_mut_ptr() as usize;
        let mut peer_page = Page([0; PAGE_BYTES]);
        let peer = peer_page.0.as_mut_ptr() as usize;
        let (host, binding) = host_fixture();
        let host_base = host.0.as_ptr() as usize;
        let packet = seed();
        for (bad, host_bad) in [(0, 0), (base + 8, host_base + 8), (base + 1, host_base + 1)] {
            unsafe {
                assert!(!fresh(bad));
                assert_eq!(publication(bad), Err("gio_port_page_invalid"));
                assert_eq!(consumed(bad), Err("gio_port_page_invalid"));
                assert_eq!(publish(bad, peer, 0, &packet), Err("gio_port_page_invalid"));
                assert_eq!(publish(base, bad, 0, &packet), Err("gio_port_page_invalid"));
                assert_eq!(read(bad, 0), Err("gio_port_page_invalid"));
                assert_eq!(consume(bad, peer, 0, 1), Err("gio_port_page_invalid"));
                assert_eq!(consume(base, bad, 0, 1), Err("gio_port_page_invalid"));
                assert!(matches!(
                    read_host_record_consumer(host_bad, binding),
                    Err(crate::artifact_stream::ArtifactStreamSplitRingErrorV2::InvalidEnvelope)
                ));
            }
        }
        assert!(page.0.iter().all(|v| *v == 0));
        assert!(peer_page.0.iter().all(|v| *v == 0));
        unsafe {
            assert!(fresh(base));
            assert_eq!(publication(base), Ok(0));
            assert_eq!(consumed(peer), Ok(0));
            assert!(read_host_record_consumer(host_base, binding).is_ok());
        }
    }
    #[test]
    fn duplex_publication_consumption_and_mutations_fail_closed() {
        let mut page = Page([0; PAGE_BYTES]);
        let base = page.0.as_mut_ptr() as usize;
        let mut peer_page = Page([0; PAGE_BYTES]);
        let peer = peer_page.0.as_mut_ptr() as usize;
        let packet = seed();
        unsafe {
            assert!(fresh(base));
            assert!(consume(peer, base, 0, 1).is_err());
            publish(base, peer, 0, &packet).unwrap();
            assert_eq!(read(base, 0).unwrap(), Some(packet.clone()));
            assert!(read(base, 1).unwrap().is_none());
            assert!(publish(base, peer, 0, &packet).is_err());
            let mut next = packet.clone();
            next.sequence = 2;
            assert!(publish(base, peer, 1, &next).is_err());
            consume(peer, base, 0, 1).unwrap();
            assert!(consume(peer, base, 0, 1).is_err());
            publish(base, peer, 1, &next).unwrap();
            assert_eq!(read(base, 1).unwrap(), Some(next));
        }
        for offset in [8, 10, 12, 16, 24, 28, 32, 40, 72, 104, 136, HEADER_BYTES] {
            let mut bytes = packet.encode().unwrap();
            bytes[offset] ^= 1;
            assert!(Packet::decode(&bytes).is_none(), "offset={offset}");
        }
        let mut bytes = packet.encode().unwrap();
        bytes[24..28].copy_from_slice(&7u32.to_le_bytes());
        assert!(Packet::decode(&bytes).is_none());
        unsafe { &*((base + PUBLICATION_OFFSET) as *const AtomicU64) }.store(4, Ordering::Release);
        assert!(unsafe { read(base, 1) }.is_err());
    }
}
