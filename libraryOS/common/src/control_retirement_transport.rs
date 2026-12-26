//! Explicit configuration and bounded diagnostic tail on existing owners.
//! Functional interaction records 1..39 and their 43 stream ACKs are unchanged.
extern crate alloc;
use crate::{control_retirement_probe as p, input_target_window as w, trace::klog2::KlogPod};
use abi::{klog2::ArtifactAckV1, proof::Digest256};
use core::sync::atomic::{AtomicU64, Ordering};
use sha2::{Digest, Sha256};

pub const CONFIG_OFFSET: usize = 512;
pub const CONFIG_BYTES: usize = 128;
pub(crate) const CONFIGURED_ACK_BYTES: usize = 128;
pub const DRAIN_OFFSET: usize = 768;
const DRAIN_BYTES: usize = 160;
const TAIL_KIND: u32 = 0x101;
pub const TAIL_EVENT: u32 = 0x0042_0101;
pub const TAIL_START: u64 = 40;
pub const TAIL_HEADER: usize = 112;
pub const PART_BYTES: usize = w::MAX_PAYLOAD - TAIL_HEADER;
pub const MAX_FRAGMENTS: usize = 2 * p::MAX_REPORT_BYTES.div_ceil(PART_BYTES)
    + crate::gtk_cold_capture::MAX_BYTES.div_ceil(PART_BYTES)
    + crate::gtk_startup_boundary152::BYTES.div_ceil(PART_BYTES)
    + 1;
pub const REPORT_REQUEST_KIND: u32 = abi::spawn::SPAWN_MSG_KIND_REQUEST;
pub const REPORT_RESPONSE_KIND: u32 = 0x102;
const REPORT_REQUEST_BYTES: usize = 160;

pub fn contract_digest() -> Digest256 {
    p::scope_digest(b"Kagiroi.ControlRetirement.V2;OffCountsTimed;A=decision-ready;B=consumer-return;1024x128;39+separate-tail-v3;startup152-actor4;raw-CNTPCT-CNTFRQ")
}
pub fn challenge_digest(mut scope: w::Scope) -> Digest256 {
    scope.address_root = 0;
    p::scope_digest(&scope.encode())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Config {
    pub mode: p::Mode,
    pub scope: Digest256,
}
impl Config {
    pub fn encode(self) -> Option<[u8; CONFIG_BYTES]> {
        if self.scope.is_zero() {
            return None;
        }
        let mut b = [0; CONFIG_BYTES];
        b[..8].copy_from_slice(b"KGRCFG01");
        b[8..10].copy_from_slice(&1u16.to_le_bytes());
        b[10..12].copy_from_slice(&(CONFIG_BYTES as u16).to_le_bytes());
        b[12..16].copy_from_slice(&(self.mode as u32).to_le_bytes());
        b[16..48].copy_from_slice(&self.scope.0);
        b[48..80].copy_from_slice(&contract_digest().0);
        let hash = Sha256::digest(&b[..96]);
        b[96..].copy_from_slice(&hash);
        Some(b)
    }
    pub fn decode(b: &[u8]) -> Option<Self> {
        if b.len() != CONFIG_BYTES {
            return None;
        }
        let c = Self {
            mode: p::Mode::from_raw(u32::from_le_bytes(b[12..16].try_into().ok()?))?,
            scope: Digest256(b[16..48].try_into().ok()?),
        };
        (c.encode()?.as_slice() == b).then_some(c)
    }
}
/// Original ACK is kept as the canonical 80B pod, not rewritten as another
/// version. Only third-ACK consumers in the configured diagnostic accept this.
pub fn configured_ack(ack: &ArtifactAckV1, mode: p::Mode) -> [u8; CONFIGURED_ACK_BYTES] {
    const _: () = assert!(<ArtifactAckV1 as KlogPod>::BYTE_LEN == 80);
    let mut b = [0; CONFIGURED_ACK_BYTES];
    b[..8].copy_from_slice(b"KGRACK01");
    b[8..10].copy_from_slice(&1u16.to_le_bytes());
    b[10..12].copy_from_slice(&(CONFIGURED_ACK_BYTES as u16).to_le_bytes());
    b[12..16].copy_from_slice(&(mode as u32).to_le_bytes());
    ack.encode_le(&mut b[16..96]);
    b[96..].copy_from_slice(&contract_digest().0);
    b
}
pub fn decode_configured_ack(b: &[u8]) -> Option<(ArtifactAckV1, p::Mode)> {
    if b.len() != CONFIGURED_ACK_BYTES {
        return None;
    }
    let mode = p::Mode::from_raw(u32::from_le_bytes(b[12..16].try_into().ok()?))?;
    let ack = crate::artifact_stream::decode_ack_payload(&b[16..96]).ok()?;
    (configured_ack(&ack, mode).as_slice() == b).then_some((ack, mode))
}
/// One full zero check, prevalidated bodies, one Release. No initialized page
/// is repaired or reinitialized, and no partially configured scope is visible.
pub unsafe fn publish_configured_challenge(
    base: usize,
    scope: w::Scope,
    mode: p::Mode,
) -> Result<(), ()> {
    if !scope.valid_challenge() {
        return Err(());
    }
    let config = Config {
        mode,
        scope: challenge_digest(scope),
    }
    .encode()
    .ok_or(())?;
    let body = scope.encode();
    if !unsafe { w::initialize_page(base) } {
        return Err(());
    }
    for (i, v) in body.iter().enumerate() {
        unsafe { core::ptr::write_volatile((base + 64 + i) as *mut u8, *v) }
    }
    for (i, v) in config.iter().enumerate() {
        unsafe { core::ptr::write_volatile((base + CONFIG_OFFSET + i) as *mut u8, *v) }
    }
    unsafe { (&*(base as *const AtomicU64)).store(1, Ordering::Release) };
    Ok(())
}
pub unsafe fn read_configured_challenge(base: usize) -> Result<Option<(w::Scope, Config)>, ()> {
    let Some(scope) = (unsafe { w::read_challenge(base) })? else {
        return Ok(None);
    };
    let mut bytes = [0; CONFIG_BYTES];
    for (i, v) in bytes.iter_mut().enumerate() {
        *v = unsafe { core::ptr::read_volatile((base + CONFIG_OFFSET + i) as *const u8) }
    }
    let config = Config::decode(&bytes).ok_or(())?;
    if config.scope != challenge_digest(scope)
        || unsafe { (&*(base as *const AtomicU64)).load(Ordering::Acquire) } != 1
    {
        return Err(());
    }
    Ok(Some((scope, config)))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DrainStart {
    pub config: Config,
    pub parent_digest: Digest256,
    pub final_digest: Digest256,
}
impl DrainStart {
    pub fn encode(self) -> Option<[u8; DRAIN_BYTES]> {
        if self.config.scope.is_zero()
            || self.parent_digest.is_zero()
            || self.final_digest.is_zero()
        {
            return None;
        }
        let mut b = [0; DRAIN_BYTES];
        b[..8].copy_from_slice(b"KGRDRA01");
        b[8..12].copy_from_slice(&(self.config.mode as u32).to_le_bytes());
        b[12..16].copy_from_slice(&(DRAIN_BYTES as u32).to_le_bytes());
        b[16..48].copy_from_slice(&self.config.scope.0);
        b[48..80].copy_from_slice(&self.parent_digest.0);
        b[80..112].copy_from_slice(&self.final_digest.0);
        let hash = Sha256::digest(&b[..128]);
        b[128..].copy_from_slice(&hash);
        Some(b)
    }
    pub fn decode(b: &[u8]) -> Option<Self> {
        if b.len() != DRAIN_BYTES {
            return None;
        }
        let value = Self {
            config: Config {
                mode: p::Mode::from_raw(u32::from_le_bytes(b[8..12].try_into().ok()?))?,
                scope: Digest256(b[16..48].try_into().ok()?),
            },
            parent_digest: Digest256(b[48..80].try_into().ok()?),
            final_digest: Digest256(b[80..112].try_into().ok()?),
        };
        (value.encode()?.as_slice() == b).then_some(value)
    }
}
pub fn report_request(drain: DrainStart) -> Option<[u8; REPORT_REQUEST_BYTES]> {
    let mut b = drain.encode()?;
    b[..8].copy_from_slice(b"KGRREQ01");
    let hash = Sha256::digest(&b[..128]);
    b[128..].copy_from_slice(&hash);
    Some(b)
}
pub fn decode_report_request(bytes: &[u8]) -> Option<DrainStart> {
    if bytes.len() != REPORT_REQUEST_BYTES || &bytes[..8] != b"KGRREQ01" {
        return None;
    }
    let value = DrainStart {
        config: Config {
            mode: p::Mode::from_raw(u32::from_le_bytes(bytes[8..12].try_into().ok()?))?,
            scope: Digest256(bytes[16..48].try_into().ok()?),
        },
        parent_digest: Digest256(bytes[48..80].try_into().ok()?),
        final_digest: Digest256(bytes[80..112].try_into().ok()?),
    };
    (report_request(value)?.as_slice() == bytes).then_some(value)
}
pub fn report_response(
    request_seq: u64,
    trace: u64,
    config: Config,
    report: &[u8],
) -> Option<alloc::vec::Vec<u8>> {
    if request_seq == 0 || trace == 0 || report.len() > p::MAX_REPORT_BYTES {
        return None;
    }
    let total = 64 + report.len();
    let mut bytes = alloc::vec![0;total];
    bytes[..8].copy_from_slice(b"KGRRSP01");
    bytes[8..12].copy_from_slice(&(total as u32).to_le_bytes());
    bytes[12..16].copy_from_slice(&(config.mode as u32).to_le_bytes());
    bytes[16..24].copy_from_slice(&request_seq.to_le_bytes());
    bytes[24..32].copy_from_slice(&trace.to_le_bytes());
    bytes[32..64].copy_from_slice(&config.scope.0);
    bytes[64..].copy_from_slice(report);
    Some(bytes)
}
pub fn decode_report_response(bytes: &[u8], seq: u64, trace: u64, config: Config) -> Option<&[u8]> {
    if bytes.len() < 64
        || bytes.len() > 64 + p::MAX_REPORT_BYTES
        || bytes.len() != u32::from_le_bytes(bytes[8..12].try_into().ok()?) as usize
        || &bytes[..8] != b"KGRRSP01"
        || u32::from_le_bytes(bytes[12..16].try_into().ok()?) != config.mode as u32
        || u64::from_le_bytes(bytes[16..24].try_into().ok()?) != seq
        || u64::from_le_bytes(bytes[24..32].try_into().ok()?) != trace
        || bytes[32..64] != config.scope.0
    {
        return None;
    }
    Some(&bytes[64..])
}
pub unsafe fn publish_drain(base: usize, value: DrainStart) -> Result<(), ()> {
    if base == 0 || base % 4096 != 0 {
        return Err(());
    }
    let bytes = value.encode().ok_or(())?;
    // Marker is distinct from the challenge and both ACK words.
    for i in 0..DRAIN_BYTES + 8 {
        if unsafe { core::ptr::read_volatile((base + DRAIN_OFFSET + i) as *const u8) } != 0 {
            return Err(());
        }
    }
    for (i, b) in bytes.iter().enumerate() {
        unsafe { core::ptr::write_volatile((base + DRAIN_OFFSET + 8 + i) as *mut u8, *b) }
    }
    unsafe { (&*((base + DRAIN_OFFSET) as *const AtomicU64)).store(1, Ordering::Release) };
    Ok(())
}
pub unsafe fn read_drain(base: usize) -> Result<Option<DrainStart>, ()> {
    if base == 0 || base % 4096 != 0 {
        return Err(());
    }
    let marker = unsafe { &*((base + DRAIN_OFFSET) as *const AtomicU64) };
    match marker.load(Ordering::Acquire) {
        0 => return Ok(None),
        1 => {}
        _ => return Err(()),
    }
    let mut bytes = [0; DRAIN_BYTES];
    for (i, v) in bytes.iter_mut().enumerate() {
        *v = unsafe { core::ptr::read_volatile((base + DRAIN_OFFSET + 8 + i) as *const u8) }
    }
    if marker.load(Ordering::Acquire) != 1 {
        return Err(());
    }
    DrainStart::decode(&bytes).map(Some).ok_or(())
}

pub struct TailPart<'a> {
    pub sequence: u64,
    pub actor: u32,
    pub index: u32,
    pub count: u32,
    pub total: u32,
    pub config: Config,
    pub report_digest: Digest256,
    pub data: &'a [u8],
}
impl TailPart<'_> {
    pub fn encode(&self) -> Option<alloc::vec::Vec<u8>> {
        if self.sequence < TAIL_START
            || self.sequence >= TAIL_START + MAX_FRAGMENTS as u64
            || self.actor > 4
            || self.config.scope.is_zero()
            || self.report_digest.is_zero()
            || self.data.len() > PART_BYTES
        {
            return None;
        }
        if self.actor != 0 {
            let total = self.total as usize;
            let (minimum, maximum) = if self.actor == 4 {
                (
                    crate::gtk_startup_boundary152::BYTES,
                    crate::gtk_startup_boundary152::BYTES,
                )
            } else if self.actor == 3 {
                (
                    crate::gtk_cold_capture::HEADER_BYTES + 32,
                    crate::gtk_cold_capture::MAX_BYTES,
                )
            } else {
                (p::HEADER_BYTES + 32, p::MAX_REPORT_BYTES)
            };
            if total > maximum
                || total < minimum
                || self.count as usize != total.div_ceil(PART_BYTES)
                || self.index >= self.count
                || self.data.len()
                    != core::cmp::min(
                        PART_BYTES,
                        total.checked_sub(self.index as usize * PART_BYTES)?,
                    )
            {
                return None;
            }
        } else if self.index != 0
            || self.count != 1
            || ![64, 128].contains(&self.total)
            || self.data.len() != self.total as usize
        {
            return None;
        }
        let mut b = alloc::vec![0;TAIL_HEADER+self.data.len()];
        b[..8].copy_from_slice(b"KGRTAL03");
        b[8..10].copy_from_slice(&2u16.to_le_bytes());
        b[10..12].copy_from_slice(&(TAIL_HEADER as u16).to_le_bytes());
        b[12..16].copy_from_slice(&self.actor.to_le_bytes());
        b[16..24].copy_from_slice(&self.sequence.to_le_bytes());
        for (o, v) in [
            (24, self.index),
            (28, self.count),
            (32, self.total),
            (36, self.data.len() as u32),
            (104, self.config.mode as u32),
        ] {
            b[o..o + 4].copy_from_slice(&v.to_le_bytes());
        }
        b[40..72].copy_from_slice(&self.config.scope.0);
        b[72..104].copy_from_slice(&self.report_digest.0);
        b[TAIL_HEADER..].copy_from_slice(self.data);
        Some(b)
    }
    pub fn decode(b: &[u8]) -> Option<TailPart<'_>> {
        if b.len() < TAIL_HEADER || b.len() > w::MAX_PAYLOAD {
            return None;
        }
        let u32_at = |o| Some(u32::from_le_bytes(b.get(o..o + 4)?.try_into().ok()?));
        let p = TailPart {
            sequence: u64::from_le_bytes(b[16..24].try_into().ok()?),
            actor: u32_at(12)?,
            index: u32_at(24)?,
            count: u32_at(28)?,
            total: u32_at(32)?,
            config: Config {
                mode: p::Mode::from_raw(u32_at(104)?)?,
                scope: Digest256(b[40..72].try_into().ok()?),
            },
            report_digest: Digest256(b[72..104].try_into().ok()?),
            data: &b[TAIL_HEADER..],
        };
        (p.encode()?.as_slice() == b).then_some(p)
    }
    pub fn digest(&self) -> Option<Digest256> {
        let mut h = Sha256::new();
        h.update(b"Kagiroi.ControlRetirement.Tail.V2\0");
        h.update(self.encode()?);
        Some(Digest256(h.finalize().into()))
    }
}
/// Existing mapped producer page, after functional39 and its consumed ACK.
pub unsafe fn publish_tail(base: usize, p: &TailPart<'_>) -> Result<Digest256, ()> {
    if base == 0 || base % 4096 != 0 {
        return Err(());
    }
    let bytes = p.encode().ok_or(())?;
    let digest = p.digest().ok_or(())?;
    let marker = unsafe { &*(base as *const AtomicU64) };
    let consumed = unsafe { &*((base + 48) as *const AtomicU64) };
    if marker.load(Ordering::Acquire).checked_add(1) != Some(p.sequence)
        || consumed.load(Ordering::Acquire).checked_add(1) != Some(p.sequence)
    {
        return Err(());
    }
    unsafe {
        core::ptr::write_volatile((base + 8) as *mut u32, TAIL_KIND);
        core::ptr::write_volatile((base + 12) as *mut u32, bytes.len() as u32);
    }
    for (i, b) in digest.0.iter().enumerate() {
        unsafe { core::ptr::write_volatile((base + 16 + i) as *mut u8, *b) }
    }
    for (i, b) in bytes.iter().enumerate() {
        unsafe { core::ptr::write_volatile((base + 64 + i) as *mut u8, *b) }
    }
    marker.store(p.sequence, Ordering::Release);
    Ok(digest)
}
pub unsafe fn read_tail(base: usize, expected: u64) -> Result<Option<alloc::vec::Vec<u8>>, ()> {
    if base == 0
        || base % 4096 != 0
        || expected < TAIL_START
        || expected >= TAIL_START + MAX_FRAGMENTS as u64
    {
        return Err(());
    }
    let marker = unsafe { &*(base as *const AtomicU64) };
    let seq = marker.load(Ordering::Acquire);
    if seq == expected - 1 {
        return Ok(None);
    }
    if seq != expected {
        return Err(());
    }
    let kind = unsafe { core::ptr::read_volatile((base + 8) as *const u32) };
    let length = unsafe { core::ptr::read_volatile((base + 12) as *const u32) } as usize;
    if kind != TAIL_KIND || !(TAIL_HEADER..=w::MAX_PAYLOAD).contains(&length) {
        return Err(());
    }
    let mut bytes = alloc::vec![0;length];
    let mut digest = [0; 32];
    for (i, b) in digest.iter_mut().enumerate() {
        *b = unsafe { core::ptr::read_volatile((base + 16 + i) as *const u8) }
    }
    for (i, b) in bytes.iter_mut().enumerate() {
        *b = unsafe { core::ptr::read_volatile((base + 64 + i) as *const u8) }
    }
    let part = TailPart::decode(&bytes).ok_or(())?;
    if marker.load(Ordering::Acquire) != seq
        || part.sequence != seq
        || part.digest() != Some(Digest256(digest))
    {
        return Err(());
    }
    Ok(Some(bytes))
}
pub unsafe fn publish_tail_ack(base: usize, part: &TailPart<'_>) -> Result<(), ()> {
    if base == 0 || base % 4096 != 0 {
        return Err(());
    }
    let marker = unsafe { &*((base + w::CONTROL_ACK_OFFSET) as *const AtomicU64) };
    if marker.load(Ordering::Acquire).checked_add(1) != Some(part.sequence) {
        return Err(());
    }
    for (i, b) in part.digest().ok_or(())?.0.iter().enumerate() {
        unsafe { core::ptr::write_volatile((base + w::CONTROL_ACK_OFFSET + 8 + i) as *mut u8, *b) }
    }
    marker.store(part.sequence, Ordering::Release);
    Ok(())
}
pub unsafe fn consume_tail_ack(
    producer: usize,
    control: usize,
    sequence: u64,
    digest: Digest256,
) -> Result<bool, ()> {
    if !(TAIL_START..TAIL_START + MAX_FRAGMENTS as u64).contains(&sequence) || digest.is_zero() {
        return Err(());
    }
    let Some((_, d)) = (unsafe { w::read_ack(control, sequence) })? else {
        return Ok(false);
    };
    if d != digest || producer == 0 || producer % 4096 != 0 {
        return Err(());
    }
    let cursor = unsafe { &*((producer + 48) as *const AtomicU64) };
    let old = cursor.load(Ordering::Acquire);
    if old == sequence {
        return Ok(true);
    }
    if old.checked_add(1) != Some(sequence) {
        return Err(());
    }
    cursor.store(sequence, Ordering::Release);
    Ok(true)
}
pub unsafe fn tail_ack_consumed(base: usize, expected: u64) -> Result<bool, ()> {
    if base == 0
        || base % 4096 != 0
        || !(TAIL_START..TAIL_START + MAX_FRAGMENTS as u64).contains(&expected)
    {
        return Err(());
    }
    let cursor = unsafe { &*((base + 48) as *const AtomicU64) }.load(Ordering::Acquire);
    if cursor > expected {
        return Err(());
    }
    Ok(cursor == expected)
}

/// Finite receiver shared by Diagnostics and host. It never resets cursors or
/// retries a failed fragment. Functional39 validation remains a separate FSM.
/// All state is private: only `observe` advances it, so no caller can mark a
/// tail complete, clear a failure or substitute a validated report.
pub struct TailCollector {
    config: Config,
    next: u64,
    complete: bool,
    failed: bool,
    actor: u32,
    index: u32,
    count: u32,
    total: u32,
    digest: Digest256,
    reports: [Option<alloc::vec::Vec<u8>>; 2],
    report_digests: [Option<Digest256>; 2],
    current: alloc::vec::Vec<u8>,
    cold_run: Option<[u8; 32]>,
    cold_capture: Option<alloc::vec::Vec<u8>>,
    cold_digest: Option<Digest256>,
    startup: Option<alloc::vec::Vec<u8>>,
    startup_digest: Option<Digest256>,
}
impl TailCollector {
    pub fn new(config: Config) -> Self {
        Self {
            config,
            next: TAIL_START,
            complete: false,
            failed: false,
            actor: 1,
            index: 0,
            count: 0,
            total: 0,
            digest: Digest256::zero(),
            reports: [None, None],
            report_digests: [None, None],
            current: alloc::vec::Vec::new(),
            cold_run: None,
            cold_capture: None,
            cold_digest: None,
            startup: None,
            startup_digest: None,
        }
    }
    /// Explicit outer selector only. The ordinary constructor rejects the
    /// cold+startup actors and their exact four-digest END roster.
    pub fn new_cold_search(config: Config, run: [u8; 32]) -> Option<Self> {
        if run == [0; 32] {
            return None;
        }
        let mut s = Self::new(config);
        s.cold_run = Some(run);
        Some(s)
    }
    pub fn config(&self) -> Config {
        self.config
    }
    /// The next TailPart sequence this collector accepts.
    pub fn next(&self) -> u64 {
        self.next
    }
    pub fn complete(&self) -> bool {
        self.complete
    }
    pub fn failed(&self) -> bool {
        self.failed
    }
    /// Display/Orchestrator reports, each set only after its validated decode.
    pub fn reports(&self) -> &[Option<alloc::vec::Vec<u8>>; 2] {
        &self.reports
    }
    pub fn cold_capture(&self) -> Option<&[u8]> {
        self.cold_capture.as_deref()
    }
    pub fn startup(&self) -> Option<&[u8]> {
        self.startup.as_deref()
    }
    pub fn observe(&mut self, bytes: &[u8]) -> Result<(), ()> {
        if self.failed || self.complete {
            return Err(());
        }
        let result = self.observe_inner(bytes);
        if result.is_err() {
            self.failed = true;
        }
        result
    }
    fn observe_inner(&mut self, bytes: &[u8]) -> Result<(), ()> {
        let p = TailPart::decode(bytes).ok_or(())?;
        if p.config != self.config || p.sequence != self.next {
            return Err(());
        }
        if p.actor == 0 {
            if self.actor != if self.cold_run.is_some() { 5 } else { 3 } || self.index != 0 {
                return Err(());
            }
            let a = self.report_digests[0].ok_or(())?;
            let b = self.report_digests[1].ok_or(())?;
            let expected_len = if self.cold_run.is_some() { 128 } else { 64 };
            if p.data.len() != expected_len
                || p.data[..32] != a.0
                || p.data[32..64] != b.0
                || (self.cold_run.is_some()
                    && (p.data[64..96] != self.cold_digest.ok_or(())?.0
                        || p.data[96..128] != self.startup_digest.ok_or(())?.0))
                || p.report_digest != p::scope_digest(p.data)
            {
                return Err(());
            }
            self.complete = true;
        } else {
            if p.actor != self.actor
                || p.index != self.index
                || (p.actor >= 3 && self.cold_run.is_none())
            {
                return Err(());
            }
            if self.index == 0 {
                self.count = p.count;
                self.total = p.total;
                self.digest = p.report_digest;
                self.current
                    .try_reserve_exact(p.total as usize)
                    .map_err(|_| ())?;
            }
            if p.count != self.count || p.total != self.total || p.report_digest != self.digest {
                return Err(());
            }
            self.current.extend_from_slice(p.data);
            self.index += 1;
            if self.index == self.count {
                if self.current.len() != self.total as usize
                    || p::scope_digest(&self.current) != self.digest
                {
                    return Err(());
                }
                if self.actor == 4 {
                    let report =
                        crate::gtk_startup_boundary152::Report::decode(&self.current).ok_or(())?;
                    let capture = crate::gtk_cold_capture::View::decode(
                        self.cold_capture.as_deref().ok_or(())?,
                    )
                    .ok_or(())?;
                    if !report.complete()
                        || report.binding != capture.binding
                        || crate::gtk_startup_boundary152::join_prefix(
                            &report,
                            self.cold_capture.as_deref().ok_or(())?,
                        )
                        .is_none()
                    {
                        return Err(());
                    }
                    self.startup = Some(core::mem::take(&mut self.current));
                    self.startup_digest = Some(self.digest);
                } else if self.actor == 3 {
                    let capture = crate::gtk_cold_capture::View::decode(&self.current).ok_or(())?;
                    if Some(capture.binding.run) != self.cold_run
                        || capture.binding.scope != self.config.scope.0
                    {
                        return Err(());
                    }
                    self.cold_capture = Some(core::mem::take(&mut self.current));
                    self.cold_digest = Some(self.digest);
                } else {
                    let report = p::Report::decode(&self.current).ok_or(())?;
                    if report.actor as u32 != self.actor
                        || report.mode != self.config.mode
                        || report.scope != self.config.scope
                    {
                        return Err(());
                    }
                    let slot = self.actor as usize - 1;
                    self.reports[slot] = Some(core::mem::take(&mut self.current));
                    self.report_digests[slot] = Some(self.digest);
                }
                self.index = 0;
                self.actor += 1;
            }
        }
        self.next = self.next.checked_add(1).ok_or(())?;
        Ok(())
    }
}
