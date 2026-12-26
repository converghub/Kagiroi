//! Bounded failure evidence for the fixed interaction12 GTK surface.
//!
//! DisplayOS copies the pixels of the latest owned GTK commit at the existing
//! owned-publication point (while the window backing is held), then binds the
//! copy to the canonical owned receipt of the same commit. The host reads it
//! only after an existing QMP pause and recomputes the pixel digest. This is a
//! diagnostic object: it never decides a cycle, never replaces the semantic
//! classifier, and an inconsistent or unbound copy is reported as such.
use crate::mac_graphics_gtk_surface::GtkSurfaceV1;
use core::sync::atomic::{AtomicU64, Ordering, fence};

pub const SYMBOL: &str = "KAGIROI_GTK_OWNED_RASTER_V2";
pub const VERSION: u16 = 2;
pub const MAGIC: [u8; 8] = *b"KGGOR002";
/// Fixed qualification geometry; other spans are counted, never copied.
pub const WIDTH: u32 = 448;
pub const HEIGHT: u32 = 309;
pub const PIXELS: usize = (WIDTH * HEIGHT) as usize;
pub const PIXEL_BYTES: usize = PIXELS * 4;
pub const HEADER_BYTES: usize = 512;
/// One slot: its own seqlock header and one complete copy.
pub const SLOT_BYTES: usize = HEADER_BYTES + PIXEL_BYTES;
/// Two slots: a stage always writes the slot that does not hold the newest
/// copy, so a pause during a copy still leaves one complete copy readable.
pub const SLOTS: usize = 2;
pub const BYTES: usize = SLOTS * SLOT_BYTES;
pub const ALIGN: usize = 64;

const STATE_NONE: u32 = 0;
/// Pixels copied; the canonical receipt of that commit has not bound them.
const STATE_STAGED: u32 = 1;
/// Pixels bound to the exact canonical owned receipt with the same digest.
pub const STATE_BOUND: u32 = 2;

const SURFACE_AT: usize = 128;
const SLOT_WORDS: usize = SLOT_BYTES / 8;

/// One-copy locator for the staged pixels. Its constructor is private.
#[derive(Clone, Copy, Debug)]
pub struct StageToken {
    publisher_address: usize,
    slot: usize,
    sequence: u64,
    width: u32,
    height: u32,
    digest: [u8; 32],
}

/// Zero-initialised (`.bss`) storage; slot headers are written on first use.
#[repr(C, align(64))]
pub struct Memory {
    words: [AtomicU64; BYTES / 8],
}
const _: () = assert!(
    core::mem::size_of::<Memory>() == BYTES
        && core::mem::align_of::<Memory>() == ALIGN
        && PIXEL_BYTES % 8 == 0
        && SLOT_BYTES % 64 == 0
);

struct Writer<'a> {
    revision: &'a AtomicU64,
    next: u64,
}
impl Drop for Writer<'_> {
    fn drop(&mut self) {
        self.revision.store(self.next, Ordering::Release);
    }
}

impl Memory {
    pub const fn new() -> Self {
        Self {
            words: [const { AtomicU64::new(0) }; BYTES / 8],
        }
    }
    fn slot(&self, slot: usize) -> &[AtomicU64] {
        &self.words[slot * SLOT_WORDS..(slot + 1) * SLOT_WORDS]
    }
    /// Single compositor writer per slot. A concurrent writer is never waited
    /// for; the attempt is dropped and the previous complete state remains.
    fn writer(&self, slot: usize) -> Option<Writer<'_>> {
        let revision = &self.slot(slot)[0];
        let old = revision.load(Ordering::Acquire);
        let next = old.checked_add(2).filter(|_| old & 1 == 0)?;
        revision
            .compare_exchange(old, old + 1, Ordering::AcqRel, Ordering::Acquire)
            .ok()?;
        // Seqlock writer: the odd revision is ordered before every body store.
        fence(Ordering::Release);
        Some(Writer { revision, next })
    }
    fn header(&self, slot: usize) -> [u8; HEADER_BYTES] {
        let mut b = [0; HEADER_BYTES];
        for (dst, w) in b.chunks_exact_mut(8).zip(self.slot(slot).iter()) {
            dst.copy_from_slice(&w.load(Ordering::Relaxed).to_le_bytes());
        }
        b
    }
    fn store(&self, slot: usize, head: &[u8; HEADER_BYTES]) {
        for (word, b) in self.slot(slot)[1..HEADER_BYTES / 8]
            .iter()
            .zip(head[8..].chunks_exact(8))
        {
            word.store(u64::from_le_bytes(b.try_into().unwrap()), Ordering::Relaxed);
        }
    }
    fn write_identity(head: &mut [u8; HEADER_BYTES], slot: usize) {
        head[8..16].copy_from_slice(&MAGIC);
        head[16..18].copy_from_slice(&VERSION.to_le_bytes());
        head[18..20].copy_from_slice(&(HEADER_BYTES as u16).to_le_bytes());
        put32(head, 20, SLOT_BYTES as u32);
        put32(head, 120, slot as u32);
        put32(head, 124, SLOTS as u32);
    }
    /// The slot holding the newest copy (largest sequence), if any.
    fn newest(&self) -> Option<usize> {
        let sequences = [0, 1].map(|slot| read_u64(&self.header(slot), 112));
        match sequences {
            [0, 0] => None,
            [a, b] => Some(usize::from(b > a)),
        }
    }
    /// Copies one complete owned raster with the digest DisplayOS computed for
    /// exactly these pixels into the slot that does not hold the newest copy.
    /// Unsupported geometry is counted on the newest slot without copying.
    pub fn stage(
        &self,
        pixels: &[u32],
        width: u32,
        height: u32,
        shm_stride: u32,
        format: u32,
        digest: [u8; 32],
    ) -> Option<StageToken> {
        let newest = self.newest();
        if width != WIDTH || height != HEIGHT || pixels.len() != PIXELS || digest == [0; 32] {
            let slot = newest.unwrap_or(0);
            let _writer = self.writer(slot)?;
            let mut head = self.header(slot);
            Self::write_identity(&mut head, slot);
            let next = read_u64(&head, 48).saturating_add(1);
            put64(&mut head, 48, next);
            self.store(slot, &head);
            return None;
        }
        let base = newest.map_or([0; HEADER_BYTES], |slot| self.header(slot));
        let slot = newest.map_or(0, |n| 1 - n);
        let _writer = self.writer(slot)?;
        let mut head = [0; HEADER_BYTES];
        Self::write_identity(&mut head, slot);
        let sequence = read_u64(&base, 112).checked_add(1)?;
        let replaced =
            read_u64(&base, 56).saturating_add(u64::from(read_u32(&base, 24) == STATE_STAGED));
        put32(&mut head, 24, STATE_STAGED);
        put64(&mut head, 32, sequence);
        put64(&mut head, 40, read_u64(&base, 40));
        put64(&mut head, 48, read_u64(&base, 48));
        put64(&mut head, 56, replaced);
        put32(&mut head, 64, width);
        put32(&mut head, 68, height);
        put32(&mut head, 72, shm_stride);
        put32(&mut head, 76, format);
        head[80..112].copy_from_slice(&digest);
        put64(&mut head, 112, sequence);
        for (word, pair) in self.slot(slot)[HEADER_BYTES / 8..]
            .iter()
            .zip(pixels.chunks_exact(2))
        {
            word.store(
                u64::from(pair[0]) | (u64::from(pair[1]) << 32),
                Ordering::Relaxed,
            );
        }
        self.store(slot, &head);
        Some(StageToken {
            publisher_address: self as *const Self as usize,
            slot,
            sequence,
            width,
            height,
            digest,
        })
    }
    /// Binds the staged copy to the canonical receipt of the same commit. Any
    /// mismatch leaves the copy staged (unbound); nothing is rewritten.
    pub fn bind(&self, token: &StageToken, surface: &GtkSurfaceV1, cycle: u32) -> bool {
        if token.publisher_address != self as *const Self as usize
            || token.slot >= SLOTS
            // Only the newest stage may bind; an older token never rebinds a
            // copy that a later stage has superseded.
            || read_u64(&self.header(1 - token.slot), 112) >= token.sequence
        {
            return false;
        }
        let Some(_writer) = self.writer(token.slot) else {
            return false;
        };
        let mut head = self.header(token.slot);
        if read_u32(&head, 24) != STATE_STAGED
            || read_u64(&head, 112) != token.sequence
            || head[80..112] != token.digest
            || !surface.valid()
            || surface.pixels_bgra_digest != token.digest
            || surface.span.width != token.width
            || surface.span.height != token.height
        {
            return false;
        }
        put32(&mut head, 24, STATE_BOUND);
        put32(&mut head, 28, cycle);
        let next = read_u64(&head, 40).saturating_add(1);
        put64(&mut head, 40, next);
        head[SURFACE_AT..SURFACE_AT + GtkSurfaceV1::BYTES].copy_from_slice(&surface.encode());
        self.store(token.slot, &head);
        true
    }
    /// Stable copy for tests and same-address-space readers.
    pub fn snapshot_into(&self, out: &mut [u8]) -> bool {
        if out.len() != BYTES {
            return false;
        }
        for (slot, dst) in out.chunks_exact_mut(SLOT_BYTES).enumerate() {
            let revision = self.slot(slot)[0].load(Ordering::Acquire);
            if revision & 1 != 0 {
                return false;
            }
            for (d, w) in dst.chunks_exact_mut(8).zip(self.slot(slot).iter()) {
                d.copy_from_slice(&w.load(Ordering::Relaxed).to_le_bytes());
            }
            fence(Ordering::Acquire);
            if self.slot(slot)[0].load(Ordering::Acquire) != revision
                || read_u64(dst, 0) != revision
            {
                return false;
            }
        }
        true
    }
}
impl Default for Memory {
    fn default() -> Self {
        Self::new()
    }
}

/// What the slot not selected held at the pause.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OtherSlotV2 {
    NeverWritten,
    /// A newer copy, or the bind of one, was being written; it is unreadable.
    Writing,
    /// A complete older copy (or an unsupported-geometry count only).
    Older {
        sequence: u64,
    },
}

/// Decoded selected slot. `recomputed_digest` is computed from the copied
/// bytes by the reader; it is compared, never trusted from the guest.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Observation {
    /// The newest complete slot; `other` says whether a newer one was writing.
    pub slot: u32,
    pub sequence: u64,
    pub other: OtherSlotV2,
    pub revision: u64,
    pub state: u32,
    pub cycle: u32,
    pub staged: u64,
    pub bound: u64,
    pub unsupported: u64,
    pub unbound_replaced: u64,
    pub width: u32,
    pub height: u32,
    pub shm_stride: u32,
    pub format: u32,
    pub staged_digest: [u8; 32],
    pub recomputed_digest: [u8; 32],
    pub surface: Option<GtkSurfaceV1>,
}
impl Observation {
    /// The copied bytes are exactly the pixels DisplayOS hashed.
    pub fn pixels_consistent(&self) -> bool {
        self.state != STATE_NONE && self.staged_digest == self.recomputed_digest
    }
    /// The consistent copy belongs to the canonical owned receipt it names.
    pub fn bound_consistent(&self) -> bool {
        self.pixels_consistent()
            && self.state == STATE_BOUND
            && self.surface.is_some_and(|s| {
                s.pixels_bgra_digest == self.staged_digest
                    && s.span.width == self.width
                    && s.span.height == self.height
            })
    }
    /// No newer copy was being written when the object was read.
    pub fn newest_copy_readable(&self) -> bool {
        self.other != OtherSlotV2::Writing
    }
}

fn decode_slot(b: &[u8], slot: usize) -> Result<Observation, &'static str> {
    let revision = read_u64(b, 0);
    if revision == 0 && b.iter().all(|v| *v == 0) {
        return Err("OWNED_RASTER_NEVER_WRITTEN");
    }
    if revision & 1 != 0 {
        return Err("OWNED_RASTER_WRITING");
    }
    if b[8..16] != MAGIC
        || u16::from_le_bytes([b[16], b[17]]) != VERSION
        || u16::from_le_bytes([b[18], b[19]]) as usize != HEADER_BYTES
        || read_u32(b, 20) as usize != SLOT_BYTES
        || read_u32(b, 120) as usize != slot
        || read_u32(b, 124) as usize != SLOTS
        || b[SURFACE_AT + GtkSurfaceV1::BYTES..HEADER_BYTES]
            .iter()
            .any(|v| *v != 0)
    {
        return Err("OWNED_RASTER_HEADER");
    }
    let state = read_u32(b, 24);
    let staged = read_u64(b, 32);
    let bound = read_u64(b, 40);
    let sequence = read_u64(b, 112);
    let surface_bytes = &b[SURFACE_AT..SURFACE_AT + GtkSurfaceV1::BYTES];
    let surface = match state {
        STATE_NONE => {
            if staged != 0 || bound != 0 || sequence != 0 || surface_bytes.iter().any(|v| *v != 0) {
                return Err("OWNED_RASTER_STATE");
            }
            None
        }
        STATE_STAGED => {
            if staged == 0 || sequence != staged || surface_bytes.iter().any(|v| *v != 0) {
                return Err("OWNED_RASTER_STATE");
            }
            None
        }
        STATE_BOUND => {
            if staged == 0 || bound == 0 || sequence != staged {
                return Err("OWNED_RASTER_STATE");
            }
            Some(GtkSurfaceV1::decode(surface_bytes).ok_or("OWNED_RASTER_SURFACE")?)
        }
        _ => return Err("OWNED_RASTER_STATE"),
    };
    let width = read_u32(b, 64);
    let height = read_u32(b, 68);
    if state != STATE_NONE && (width != WIDTH || height != HEIGHT) {
        return Err("OWNED_RASTER_GEOMETRY");
    }
    use sha2::Digest;
    let recomputed: [u8; 32] = sha2::Sha256::digest(&b[HEADER_BYTES..SLOT_BYTES]).into();
    Ok(Observation {
        slot: slot as u32,
        sequence,
        other: OtherSlotV2::NeverWritten,
        revision,
        state,
        cycle: read_u32(b, 28),
        staged,
        bound,
        unsupported: read_u64(b, 48),
        unbound_replaced: read_u64(b, 56),
        width,
        height,
        shm_stride: read_u32(b, 72),
        format: read_u32(b, 76),
        staged_digest: b[80..112].try_into().unwrap(),
        recomputed_digest: recomputed,
        surface,
    })
}

/// Structural decode of both slots, selecting the newest complete one. Digest
/// disagreement is returned as data, not an error. A structural defect in
/// either slot fails the whole decode; a writing slot never does by itself.
pub fn decode(b: &[u8]) -> Result<Observation, &'static str> {
    if b.len() != BYTES {
        return Err("OWNED_RASTER_LENGTH");
    }
    let slots: [Result<Observation, &'static str>; SLOTS] =
        core::array::from_fn(|i| decode_slot(&b[i * SLOT_BYTES..(i + 1) * SLOT_BYTES], i));
    for slot in &slots {
        if let Err(e) = slot
            && !matches!(*e, "OWNED_RASTER_NEVER_WRITTEN" | "OWNED_RASTER_WRITING")
        {
            return Err(e);
        }
    }
    let other_of = |i: usize| match slots[1 - i] {
        Ok(o) => OtherSlotV2::Older {
            sequence: o.sequence,
        },
        Err("OWNED_RASTER_WRITING") => OtherSlotV2::Writing,
        Err(_) => OtherSlotV2::NeverWritten,
    };
    let selected = match (&slots[0], &slots[1]) {
        (Ok(a), Ok(b)) => {
            if a.sequence == b.sequence && a.sequence != 0 {
                return Err("OWNED_RASTER_STATE");
            }
            usize::from(b.sequence > a.sequence)
        }
        (Ok(_), Err(_)) => 0,
        (Err(_), Ok(_)) => 1,
        (Err(a), Err(b)) => {
            return Err(
                if *a == "OWNED_RASTER_WRITING" || *b == "OWNED_RASTER_WRITING" {
                    "OWNED_RASTER_WRITING"
                } else {
                    "OWNED_RASTER_NEVER_WRITTEN"
                },
            );
        }
    };
    let mut observation = slots[selected]?;
    observation.other = other_of(selected);
    Ok(observation)
}

/// The copied pixel bytes (little-endian BGRA words) of one decoded slot.
pub fn pixel_bytes(b: &[u8], slot: u32) -> Option<&[u8]> {
    let slot = slot as usize;
    (b.len() == BYTES && slot < SLOTS)
        .then(|| &b[slot * SLOT_BYTES + HEADER_BYTES..(slot + 1) * SLOT_BYTES])
}

fn read_u64(b: &[u8], at: usize) -> u64 {
    u64::from_le_bytes(b[at..at + 8].try_into().unwrap())
}
fn read_u32(b: &[u8], at: usize) -> u32 {
    u32::from_le_bytes(b[at..at + 4].try_into().unwrap())
}
fn put64(b: &mut [u8], at: usize, v: u64) {
    b[at..at + 8].copy_from_slice(&v.to_le_bytes());
}
fn put32(b: &mut [u8], at: usize, v: u32) {
    b[at..at + 4].copy_from_slice(&v.to_le_bytes());
}

#[cfg(test)]
mod tests {
    extern crate std;
    use super::*;
    use std::{vec, vec::Vec};

    fn surface(digest: [u8; 32]) -> GtkSurfaceV1 {
        use crate::mac_graphics_gtk_surface::{GTK_APP_ID, GTK_ENTRY_SHA256, ShmSpanV1};
        use sha2::Digest;
        let s = GtkSurfaceV1 {
            source_namespace: crate::spawn_policy::USER_NAMESPACE_OCI_STAGING_ID,
            pid: 4103,
            client_tag: 1,
            peer_pid: 4103,
            peer_uid: 1000,
            peer_gid: 1000,
            window_id: 0x5000,
            surface_id: 15,
            xdg_surface_id: 16,
            toplevel_id: 17,
            buffer_id: 18,
            pool_id: 19,
            format: 1,
            span: ShmSpanV1 {
                offset: 0,
                width: WIDTH,
                height: HEIGHT,
                stride: WIDTH * 4,
                pool_len: u64::from(WIDTH * 4 * HEIGHT),
            },
            configured_serial: 7,
            acked_serial: 7,
            commit_sequence: 13,
            owned_revision: 12,
            request_seq: 8,
            request_trace: 13,
            launch_digest: [3; 32],
            entry_digest: GTK_ENTRY_SHA256,
            pixels_bgra_digest: digest,
            app_id_digest: sha2::Sha256::digest(GTK_APP_ID.as_bytes()).into(),
        };
        assert!(s.valid());
        s
    }
    fn pixels(seed: u32) -> Vec<u32> {
        (0..PIXELS as u32)
            .map(|i| i.wrapping_mul(2654435761) ^ seed)
            .collect()
    }
    fn digest(p: &[u32]) -> [u8; 32] {
        use sha2::Digest;
        let mut h = sha2::Sha256::new();
        for v in p {
            h.update(v.to_le_bytes());
        }
        h.finalize().into()
    }
    fn snap(m: &Memory) -> Vec<u8> {
        let mut out = vec![0; BYTES];
        assert!(m.snapshot_into(&mut out));
        out
    }

    #[test]
    fn staged_then_bound_copy_recomputes_the_same_digest_and_binds_the_receipt() {
        static M: Memory = Memory::new();
        let m = &M;
        assert_eq!(decode(&snap(&m)), Err("OWNED_RASTER_NEVER_WRITTEN"));
        let p = pixels(7);
        let d = digest(&p);
        let token = m.stage(&p, WIDTH, HEIGHT, 1792, 1, d).unwrap();
        let staged = decode(&snap(&m)).unwrap();
        assert_eq!(staged.state, STATE_STAGED);
        assert!(staged.pixels_consistent());
        assert!(!staged.bound_consistent());
        assert_eq!(staged.recomputed_digest, d);
        let s = surface(d);
        assert!(m.bind(&token, &s, 1));
        let bound = decode(&snap(&m)).unwrap();
        assert!(bound.bound_consistent());
        assert_eq!(bound.cycle, 1);
        assert_eq!(bound.surface, Some(s));
        let raw = snap(&m);
        assert_eq!(
            pixel_bytes(&raw, bound.slot).unwrap()[..4],
            p[0].to_le_bytes()
        );
        // A token cannot bind twice or bind a later stage.
        assert!(!m.bind(&token, &s, 1));
    }

    #[test]
    fn mismatched_receipt_unsupported_geometry_and_replaced_stage_stay_explicit() {
        static M: Memory = Memory::new();
        let m = &M;
        let p = pixels(1);
        let d = digest(&p);
        let token = m.stage(&p, WIDTH, HEIGHT, 1792, 1, d).unwrap();
        // Receipt for different pixels never binds this copy.
        assert!(!m.bind(&token, &surface([3; 32]), 1));
        let mut wrong_span = surface(d);
        wrong_span.span.height -= 1;
        assert!(!m.bind(&token, &wrong_span, 1));
        assert_eq!(decode(&snap(&m)).unwrap().state, STATE_STAGED);
        // A second stage replaces the unbound copy and is counted.
        let q = pixels(2);
        let later = m.stage(&q, WIDTH, HEIGHT, 1792, 1, digest(&q)).unwrap();
        let o = decode(&snap(&m)).unwrap();
        assert_eq!((o.staged, o.unbound_replaced), (2, 1));
        // The superseded copy is still intact, but its token never binds it.
        assert!(!m.bind(&token, &surface(d), 1));
        assert!(m.bind(&later, &surface(digest(&q)), 2));
        // Unsupported geometry is counted and leaves the bound copy intact.
        assert!(m.stage(&q[..10], 2, 5, 8, 1, [1; 32]).is_none());
        let o = decode(&snap(&m)).unwrap();
        assert_eq!(o.unsupported, 1);
        assert!(o.bound_consistent());
    }

    #[test]
    fn a_pause_during_a_copy_or_bind_still_reads_the_newest_complete_copy() {
        static M: Memory = Memory::new();
        let m = &M;
        let a = pixels(11);
        let ta = m.stage(&a, WIDTH, HEIGHT, 1792, 1, digest(&a)).unwrap();
        assert!(m.bind(&ta, &surface(digest(&a)), 1));
        let first = decode(&snap(&m)).unwrap();
        assert_eq!((first.slot, first.sequence), (0, 1));
        assert_eq!(first.other, OtherSlotV2::NeverWritten);
        let b = pixels(12);
        let tb = m.stage(&b, WIDTH, HEIGHT, 1792, 1, digest(&b)).unwrap();
        assert!(m.bind(&tb, &surface(digest(&b)), 2));
        let raw = snap(&m);
        let newest = decode(&raw).unwrap();
        assert_eq!((newest.slot, newest.sequence), (1, 2));
        assert_eq!(newest.other, OtherSlotV2::Older { sequence: 1 });
        assert!(newest.bound_consistent() && newest.newest_copy_readable());
        assert_eq!((newest.staged, newest.bound), (2, 2));
        assert_eq!(pixel_bytes(&raw, 1).unwrap()[..4], b[0].to_le_bytes());
        assert_eq!(pixel_bytes(&raw, 0).unwrap()[..4], a[0].to_le_bytes());
        // The next stage writes slot 0; paused mid-copy, slot 1 stays readable
        // and the reader is told that a newer copy was being written.
        let mut copying = raw.clone();
        copying[0] |= 1;
        copying[HEADER_BYTES..HEADER_BYTES + 64].fill(0xa5);
        let o = decode(&copying).unwrap();
        assert_eq!((o.slot, o.sequence), (1, 2));
        assert_eq!(o.other, OtherSlotV2::Writing);
        assert!(o.bound_consistent() && !o.newest_copy_readable());
        // Paused mid-bind of slot 1: the older complete copy is selected and
        // named as such, never presented as the newest.
        let mut binding = raw.clone();
        binding[SLOT_BYTES] |= 1;
        let o = decode(&binding).unwrap();
        assert_eq!((o.slot, o.sequence, o.other), (0, 1, OtherSlotV2::Writing));
        assert!(o.bound_consistent());
        // Two copies claiming one sequence, or a slot index swap, are defects.
        let mut same = raw.clone();
        same[SLOT_BYTES + 32..SLOT_BYTES + 40].copy_from_slice(&1u64.to_le_bytes());
        same[SLOT_BYTES + 112..SLOT_BYTES + 120].copy_from_slice(&1u64.to_le_bytes());
        assert_eq!(decode(&same), Err("OWNED_RASTER_STATE"));
        let mut swapped = raw.clone();
        swapped[120] = 1;
        assert_eq!(decode(&swapped), Err("OWNED_RASTER_HEADER"));
        // The writer alternates: the third stage replaces slot 0, not slot 1.
        let c = pixels(13);
        let tc = m.stage(&c, WIDTH, HEIGHT, 1792, 1, digest(&c)).unwrap();
        assert!(!m.bind(&tb, &surface(digest(&b)), 2));
        assert!(m.bind(&tc, &surface(digest(&c)), 3));
        let o = decode(&snap(&m)).unwrap();
        assert_eq!((o.slot, o.sequence, o.cycle), (0, 3, 3));
        assert_eq!(o.other, OtherSlotV2::Older { sequence: 2 });
    }

    #[test]
    fn digest_disagreement_and_structural_defects_are_reported_not_hidden() {
        static M: Memory = Memory::new();
        let m = &M;
        let p = pixels(9);
        let token = m.stage(&p, WIDTH, HEIGHT, 1792, 1, digest(&p)).unwrap();
        assert!(m.bind(&token, &surface(digest(&p)), 1));
        let raw = snap(&m);
        // A changed copied pixel is data: decoded, but not consistent.
        let mut changed = raw.clone();
        changed[HEADER_BYTES] ^= 1;
        let o = decode(&changed).unwrap();
        assert!(!o.pixels_consistent() && !o.bound_consistent());
        // Torn/writing, wrong version, length and state are structural errors.
        let mut writing = raw.clone();
        writing[0] |= 1;
        assert_eq!(decode(&writing), Err("OWNED_RASTER_WRITING"));
        let mut version = raw.clone();
        version[16] ^= 1;
        assert_eq!(decode(&version), Err("OWNED_RASTER_HEADER"));
        assert_eq!(decode(&raw[1..]), Err("OWNED_RASTER_LENGTH"));
        let mut state = raw.clone();
        state[24] = 9;
        assert_eq!(decode(&state), Err("OWNED_RASTER_STATE"));
        let mut geometry = raw;
        geometry[64] ^= 1;
        assert_eq!(decode(&geometry), Err("OWNED_RASTER_GEOMETRY"));
    }
}
