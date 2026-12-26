//! A private control page and data window for one LinuxCompat mount and its StorageOS provider.
//! The kernel forwards an opaque locator. Device policy and page I/O live in the services.
use crate::capability::CapToken;
use core::sync::atomic::{AtomicU8, AtomicU32, AtomicU64, Ordering::Relaxed};

pub const ATTACH: u32 = 0x104;
pub const PAGE: usize = 4096;
pub const DATA_BYTES: u64 = 8 * 1024 * 1024 * 1024;
pub const DATA_LBA: u64 = super::build_volume::INPUT_LBA;
pub const DISK_BYTES: u64 = DATA_LBA * 512 + DATA_BYTES;
pub const SLOTS: u32 = (DATA_BYTES / PAGE as u64) as u32;
pub const MAGIC: u32 = u32::from_le_bytes(*b"KGWP");
// Both the page device and image publication use the same control word.
// Rust rejects duplicate discriminants anywhere in this wire namespace.
#[repr(u32)]
pub(super) enum Operation {
    Read = 1,
    Write = 2,
    Flush = 3,
    BeginImage = 4,
    MapImage = 5,
    SealImage = 6,
    ReadInput = 7,
    ReadParent = 8,
    ReadPages = 9,
    ReadInputPages = 10,
    WritePages = 11,
}
pub const READ: u32 = Operation::Read as u32;
pub const WRITE: u32 = Operation::Write as u32;
pub const FLUSH: u32 = Operation::Flush as u32;
pub const READ_PAGES: u32 = Operation::ReadPages as u32;
pub const READ_INPUT_PAGES: u32 = Operation::ReadInputPages as u32;
pub const WRITE_PAGES: u32 = Operation::WritePages as u32;
pub const READ_WINDOW_PAGES: usize = 16;
pub const WRITE_WINDOW_PAGES: usize = 4 * READ_WINDOW_PAGES;
/// Reads above the original window require a separately acknowledged offer.
pub const BULK_READ_WINDOW_PAGES: usize = WRITE_WINDOW_PAGES;
const BULK_READ_OFFER: u32 = u32::from_le_bytes(*b"KGR4");
const BULK_WRITE_OFFER: u32 = u32::from_le_bytes(*b"KGW4");
pub const INPUT_PAGE_MAP: u32 = u32::from_le_bytes(*b"KGI1");
pub const READ_WINDOW_OFFER: u32 = u32::from_le_bytes(*b"KGR2");
/// Optional encoding of the already mapped multi-page payload only.
pub const WORD_WINDOW: u32 = u32::from_le_bytes(*b"KGW8");
const REQUEST_DOORBELL: u32 = u32::from_le_bytes(*b"KGN1");
pub const OFFERED: u32 = 1;
pub const IDLE: u32 = 2;
pub const REQUEST: u32 = 3;
pub const COMPLETE: u32 = 4;
pub const CLOSED: u32 = 5;

#[repr(C, align(64))]
#[cfg_attr(test, derive(Default))]
pub struct Control {
    pub magic: AtomicU32,
    pub state: AtomicU32,
    pub generation: AtomicU64,
    pub root_pid: AtomicU32,
    pub namespace: AtomicU32,
    pub sequence: AtomicU64,
    pub op: AtomicU32,
    pub slot: AtomicU32,
    pub error: core::sync::atomic::AtomicI32,
    pub input_bytes: AtomicU64,
    pub slot_count: AtomicU32,
    legacy_padding: u32,
    // The original two-page offer ends above. The mount publishes the extra
    // page grants before OFFERED; the provider acknowledges them before IDLE.
    pub read_window_offer: AtomicU32,
    pub accepted_read_pages: AtomicU32,
    pub read_count: AtomicU32,
    extra_pages: [SharedPageCap; READ_WINDOW_PAGES - 1],
    /// Zero for a legacy provider. Published only after the complete window is mapped.
    pub accepted_write_pages: AtomicU32,
    pub word_window_offer: AtomicU32,
    pub accepted_word_window: AtomicU32,
    /// Set by a provider that verifies input-page references during publication.
    pub input_page_map: AtomicU32,
    request_doorbell_offer: AtomicU32,
    request_doorbell: SharedPageCap,
    // Append-only optional extension. The legacy read/word/doorbell fields
    // keep exactly their offsets and the old provider acknowledges 16 pages.
    bulk_write_offer: AtomicU32,
    bulk_write_extra: [[SharedPageCap; READ_WINDOW_PAGES]; 3],
    bulk_read_offer: AtomicU32,
    accepted_bulk_read: AtomicU32,
}
const _: () = assert!(core::mem::size_of::<Control>() <= PAGE);
const _: () = assert!(core::mem::offset_of!(Control, read_window_offer) == 64);
const _: () = assert!(core::mem::offset_of!(Control, accepted_write_pages) == 320);

const _: () = assert!(core::mem::offset_of!(Control, word_window_offer) == 324);
const _: () = assert!(core::mem::offset_of!(Control, accepted_word_window) == 328);

/// The caller supplies the extent it owns for the current handoff. Both
/// participants choose the width before IDLE and keep it for the generation.
#[derive(Clone, Copy)]
pub enum SharedWindow<'a> {
    Bytes(&'a [AtomicU8]),
    Words(&'a [AtomicU64]),
}

impl SharedWindow<'_> {
    pub fn len_bytes(self) -> usize {
        match self {
            Self::Bytes(bytes) => bytes.len(),
            Self::Words(words) => core::mem::size_of_val(words),
        }
    }

    pub fn store(self, offset: usize, input: &[u8]) -> Option<()> {
        let end = offset.checked_add(input.len())?;
        match self {
            Self::Bytes(data) => {
                for (dst, &value) in data.get(offset..end)?.iter().zip(input) {
                    dst.store(value, Relaxed);
                }
            }
            Self::Words(data) => {
                if (offset | end) & 7 != 0 {
                    return None;
                }
                for (dst, bytes) in data
                    .get(offset / 8..end / 8)?
                    .iter()
                    .zip(input.as_chunks::<8>().0)
                {
                    dst.store(u64::from_ne_bytes(*bytes), Relaxed);
                }
            }
        }
        Some(())
    }

    pub fn load(self, offset: usize, out: &mut [u8]) -> Option<()> {
        let end = offset.checked_add(out.len())?;
        match self {
            Self::Bytes(data) => {
                for (dst, src) in out.iter_mut().zip(data.get(offset..end)?) {
                    *dst = src.load(Relaxed);
                }
            }
            Self::Words(data) => {
                if (offset | end) & 7 != 0 {
                    return None;
                }
                for (dst, src) in out
                    .as_chunks_mut::<8>()
                    .0
                    .iter_mut()
                    .zip(data.get(offset / 8..end / 8)?)
                {
                    *dst = src.load(Relaxed).to_ne_bytes();
                }
            }
        }
        Some(())
    }
}

#[repr(C)]
#[cfg_attr(test, derive(Default))]
struct SharedPageCap {
    res_id: AtomicU32,
    rights: AtomicU32,
    mac: AtomicU64,
}

impl Control {
    pub fn offer_request_doorbell(&self) {
        self.request_doorbell_offer.store(REQUEST_DOORBELL, Relaxed);
    }

    pub fn wants_request_doorbell(&self) -> bool {
        self.request_doorbell_offer.load(Relaxed) == REQUEST_DOORBELL
    }

    /// Only the provider holding an exact grant may publish the cap; these
    /// bytes alone confer nothing. The provider publishes IDLE after this.
    pub fn publish_request_doorbell(&self, token: CapToken) {
        self.request_doorbell.res_id.store(token.res_id, Relaxed);
        self.request_doorbell.rights.store(token.rights, Relaxed);
        self.request_doorbell.mac.store(token.mac, Relaxed);
    }

    /// Called only after observing the provider's IDLE acknowledgement.
    pub fn request_doorbell(&self) -> Option<CapToken> {
        use crate::capability::{EVENT_TX_RESOURCE_TYPE_V1, Rights};
        let cap = CapToken {
            res_id: self.request_doorbell.res_id.load(Relaxed),
            rights: self.request_doorbell.rights.load(Relaxed),
            mac: self.request_doorbell.mac.load(Relaxed),
        };
        (self.wants_request_doorbell()
            && cap.res_id >> 28 == u32::from(EVENT_TX_RESOURCE_TYPE_V1)
            && cap.rights == (Rights::R | Rights::W | Rights::D | Rights::S).bits()
            && cap.mac != 0)
            .then_some(cap)
    }

    pub fn offer_read_window(&self, caps: &[CapToken; READ_WINDOW_PAGES - 1]) {
        for (shared, cap) in self.extra_pages.iter().zip(caps) {
            shared.res_id.store(cap.res_id, Relaxed);
            shared.rights.store(cap.rights, Relaxed);
            shared.mac.store(cap.mac, Relaxed);
        }
        self.word_window_offer.store(WORD_WINDOW, Relaxed);
        self.read_window_offer.store(READ_WINDOW_OFFER, Relaxed);
    }

    /// A zero acknowledgement is the legacy byte layout. Reject unfamiliar
    /// acknowledgements before either participant accesses a multi-page payload.
    pub fn word_window_accepted(&self, mapped_pages: usize) -> Option<bool> {
        match self.accepted_word_window.load(Relaxed) {
            0 => Some(false),
            WORD_WINDOW
                if mapped_pages == READ_WINDOW_PAGES
                    && self.read_window_offer.load(Relaxed) == READ_WINDOW_OFFER
                    && self.word_window_offer.load(Relaxed) == WORD_WINDOW =>
            {
                Some(true)
            }
            _ => None,
        }
    }

    pub fn read_window_caps(
        &self,
        first_data: CapToken,
    ) -> Option<[CapToken; READ_WINDOW_PAGES - 1]> {
        Self::consecutive_caps(first_data, self.extra_pages.iter())
    }

    pub fn offer_bulk_write_pages(
        &self,
        caps: &[CapToken; WRITE_WINDOW_PAGES - READ_WINDOW_PAGES],
    ) {
        for (shared, cap) in self.bulk_write_extra.iter().flatten().zip(caps) {
            shared.res_id.store(cap.res_id, Relaxed);
            shared.rights.store(cap.rights, Relaxed);
            shared.mac.store(cap.mac, Relaxed);
        }
        self.bulk_write_offer.store(BULK_WRITE_OFFER, Relaxed);
    }

    pub fn clear_bulk_write_offer(&self) {
        self.bulk_write_offer.store(0, Relaxed);
        self.bulk_read_offer.store(0, Relaxed);
        self.accepted_bulk_read.store(0, Relaxed);
    }

    pub fn offer_bulk_reads(&self) {
        self.bulk_read_offer.store(BULK_READ_OFFER, Relaxed);
    }

    fn bulk_reads_allowed(&self, read_pages: usize, write_pages: usize) -> bool {
        read_pages == READ_WINDOW_PAGES
            && write_pages == WRITE_WINDOW_PAGES
            && self.offers_bulk_writes()
            && self.bulk_read_offer.load(Relaxed) == BULK_READ_OFFER
    }

    /// Call only after mapping and validating every grant. The legacy read
    /// acknowledgement keeps its original value for clients without this offer.
    pub fn acknowledge_bulk_reads(&self, read_pages: usize, write_pages: usize) -> usize {
        let allowed = self.bulk_reads_allowed(read_pages, write_pages);
        self.accepted_bulk_read
            .store(if allowed { BULK_READ_OFFER } else { 0 }, Relaxed);
        if allowed {
            BULK_READ_WINDOW_PAGES
        } else {
            read_pages
        }
    }

    pub fn negotiated_read_window(&self, read_pages: usize, write_pages: usize) -> Option<usize> {
        match self.accepted_bulk_read.load(Relaxed) {
            0 => Some(read_pages),
            BULK_READ_OFFER if self.bulk_reads_allowed(read_pages, write_pages) => {
                Some(BULK_READ_WINDOW_PAGES)
            }
            _ => None,
        }
    }

    pub fn offers_bulk_writes(&self) -> bool {
        self.bulk_write_offer.load(Relaxed) == BULK_WRITE_OFFER
    }

    pub fn bulk_write_caps(
        &self,
        last_read_page: CapToken,
    ) -> Option<[CapToken; WRITE_WINDOW_PAGES - READ_WINDOW_PAGES]> {
        if !self.offers_bulk_writes() {
            return None;
        }
        Self::consecutive_caps(last_read_page, self.bulk_write_extra.iter().flatten())
    }

    fn consecutive_caps<'a, const N: usize>(
        first: CapToken,
        mut shared: impl Iterator<Item = &'a SharedPageCap>,
    ) -> Option<[CapToken; N]> {
        let mut caps = [CapToken::empty(); N];
        let mut previous = first.res_id;
        for cap in &mut caps {
            let page = shared.next()?;
            *cap = CapToken {
                res_id: page.res_id.load(Relaxed),
                rights: page.rights.load(Relaxed),
                mac: page.mac.load(Relaxed),
            };
            if previous.checked_add(1) != Some(cap.res_id) || !is_shared_page(*cap) {
                return None;
            }
            previous = cap.res_id;
        }
        shared.next().is_none().then_some(caps)
    }
}

pub fn page_window_range(
    first: u32,
    count: u32,
    slots: u32,
    window: usize,
) -> Option<core::ops::Range<u32>> {
    let end = first.checked_add(count)?;
    ((2..=READ_WINDOW_PAGES).contains(&window)
        && (2..=window).contains(&(count as usize))
        && end <= slots)
        .then_some(first..end)
}
pub use page_window_range as read_page_range;

/// Range for a direction whose full extension has been admitted locally.
pub fn granted_page_range(
    first: u32,
    count: u32,
    slots: u32,
    window: usize,
) -> Option<core::ops::Range<u32>> {
    if window != WRITE_WINDOW_PAGES {
        return page_window_range(first, count, slots, window);
    }
    let end = first.checked_add(count)?;
    ((2..=WRITE_WINDOW_PAGES as u32).contains(&count) && end <= slots).then_some(first..end)
}

pub use granted_page_range as write_page_range;

/// Number of acknowledged data pages the client will copy out for this operation.
pub fn request_read_count(op: u32, output_bytes: Option<usize>, window: usize) -> Option<u32> {
    use super::workspace_image as image;
    match (op, output_bytes) {
        (READ_PAGES | READ_INPUT_PAGES, Some(bytes)) if bytes % PAGE == 0 => {
            let pages = u32::try_from(bytes / PAGE).ok()?;
            granted_page_range(0, pages, BULK_READ_WINDOW_PAGES as u32, window).map(|_| pages)
        }
        (READ | image::READ_INPUT | image::READ_PARENT, Some(PAGE)) => Some(1),
        (WRITE | FLUSH | image::BEGIN | image::MAP | image::SEAL, None) => Some(0),
        _ => None,
    }
}

fn is_shared_page(cap: CapToken) -> bool {
    cap.res_id != 0
        && cap.res_id >> 28 == 0
        && cap.mac != 0
        && cap.rights == crate::syscall::UnmappedRamModeV1::SharedData.rights()
}

/// Only an explicitly provisioned disposable workspace disk may back a mount.
pub fn media_header() -> [u8; 512] {
    let mut bytes = [0; 512];
    bytes[..8].copy_from_slice(b"KGWSD001");
    bytes[8..16].copy_from_slice(&DISK_BYTES.to_le_bytes());
    bytes[16..24].copy_from_slice(&DATA_LBA.to_le_bytes());
    bytes[24..28].copy_from_slice(&SLOTS.to_le_bytes());
    bytes
}

pub fn encode_caps(caps: &[crate::capability::CapToken; 2]) -> [u8; 32] {
    let mut out = [0; 32];
    for (cap, bytes) in caps.iter().zip(out.chunks_exact_mut(16)) {
        bytes[..4].copy_from_slice(&cap.res_id.to_le_bytes());
        bytes[4..8].copy_from_slice(&cap.rights.to_le_bytes());
        bytes[8..].copy_from_slice(&cap.mac.to_le_bytes());
    }
    out
}

pub fn decode_caps(bytes: &[u8; 32]) -> Option<[crate::capability::CapToken; 2]> {
    let mut caps = [crate::capability::CapToken::empty(); 2];
    for (cap, bytes) in caps.iter_mut().zip(bytes.chunks_exact(16)) {
        *cap = crate::capability::CapToken {
            res_id: u32::from_le_bytes(bytes[..4].try_into().ok()?),
            rights: u32::from_le_bytes(bytes[4..8].try_into().ok()?),
            mac: u64::from_le_bytes(bytes[8..].try_into().ok()?),
        };
        if !is_shared_page(*cap) {
            return None;
        }
    }
    (caps[0].res_id.checked_add(1) == Some(caps[1].res_id)).then_some(caps)
}

#[cfg(test)]
mod read_window_tests {
    use super::*;

    #[test]
    fn bulk_reads_require_an_independent_offer_and_a_complete_live_window() {
        let c = Control::default();
        c.bulk_write_offer.store(BULK_WRITE_OFFER, Relaxed);
        assert_eq!(c.acknowledge_bulk_reads(16, 64), 16);
        c.offer_bulk_reads();
        assert_eq!(c.negotiated_read_window(16, 64), Some(16));
        assert_eq!(c.acknowledge_bulk_reads(16, 16), 16);
        assert_eq!(c.acknowledge_bulk_reads(16, 64), 64);
        assert_eq!(c.negotiated_read_window(16, 64), Some(64));
        assert_eq!(c.negotiated_read_window(16, 16), None);
        assert_eq!(
            request_read_count(READ_PAGES, Some(64 * PAGE), 64),
            Some(64)
        );
        assert_eq!(
            request_read_count(READ_INPUT_PAGES, Some(17 * PAGE), 16),
            None
        );
        assert_eq!(
            request_read_count(READ_INPUT_PAGES, Some(65 * PAGE), 64),
            None
        );
        c.clear_bulk_write_offer();
        c.accepted_bulk_read.store(BULK_READ_OFFER, Relaxed);
        assert_eq!(c.negotiated_read_window(16, 64), None);
    }

    #[test]
    fn request_doorbell_requires_opt_in_and_event_capability_shape() {
        use crate::capability::{EVENT_TX_RESOURCE_TYPE_V1, Rights};
        let control = Control::default();
        assert!(!control.wants_request_doorbell());
        assert_eq!(control.request_doorbell(), None); // old client and provider
        control.offer_request_doorbell();
        assert_eq!(control.request_doorbell(), None); // old provider
        let cap = CapToken {
            res_id: (u32::from(EVENT_TX_RESOURCE_TYPE_V1) << 28) | 3,
            rights: (Rights::R | Rights::W | Rights::D | Rights::S).bits(),
            mac: 9,
        };
        control.publish_request_doorbell(CapToken { res_id: 3, ..cap });
        assert_eq!(control.request_doorbell(), None);
        control.publish_request_doorbell(CapToken { mac: 0, ..cap });
        assert_eq!(control.request_doorbell(), None);
        control.publish_request_doorbell(cap);
        assert_eq!(control.request_doorbell(), Some(cap));
        control.request_doorbell_offer.store(2, Relaxed);
        assert_eq!(control.request_doorbell(), None);
    }

    #[test]
    fn word_window_requires_matching_ack_and_preserves_exact_bytes_at_offsets() {
        let control = Control::default();
        assert_eq!(control.word_window_accepted(READ_WINDOW_PAGES), Some(false));
        control.accepted_word_window.store(WORD_WINDOW, Relaxed);
        assert_eq!(control.word_window_accepted(READ_WINDOW_PAGES), None);
        control.word_window_offer.store(WORD_WINDOW, Relaxed);
        assert_eq!(control.word_window_accepted(READ_WINDOW_PAGES), None);
        control.read_window_offer.store(READ_WINDOW_OFFER, Relaxed);
        assert_eq!(control.word_window_accepted(1), None);
        assert_eq!(control.word_window_accepted(READ_WINDOW_PAGES), Some(true));
        control.accepted_word_window.store(1, Relaxed);
        assert_eq!(control.word_window_accepted(READ_WINDOW_PAGES), None);

        let data = core::array::from_fn::<_, 4, _>(|_| AtomicU64::new(u64::MAX));
        let view = SharedWindow::Words(&data);
        let source = core::array::from_fn::<_, 16, _>(|i| (i * 11) as u8);
        assert_eq!(view.store(8, &source), Some(()));
        let mut out = [0; 16];
        assert_eq!(view.load(8, &mut out), Some(()));
        assert_eq!(out, source);
        assert_eq!(view.store(1, &source), None);
        assert_eq!(view.store(24, &source), None);
        assert_eq!(view.load(usize::MAX, &mut out), None);
        assert_eq!(view.load(8, &mut out[..7]), None);
        assert_eq!(out, source);
        assert_eq!(data[0].load(Relaxed), u64::MAX);
        assert_eq!(data[3].load(Relaxed), u64::MAX);
    }

    #[test]
    fn bulk_write_window_requires_all_consecutive_extra_grants_and_a_complete_local_mapping() {
        let c = Control::default();
        let cap = |res_id| CapToken {
            res_id,
            rights: crate::syscall::UnmappedRamModeV1::SharedData.rights(),
            mac: 7,
        };
        let last = cap(31);
        let tail = core::array::from_fn(|i| cap(32 + i as u32));
        assert!(!c.offers_bulk_writes());
        assert!(c.bulk_write_caps(last).is_none());
        c.offer_bulk_write_pages(&tail);
        assert_eq!(c.bulk_write_caps(last), Some(tail));
        assert!(c.bulk_write_caps(cap(30)).is_none());
        c.bulk_write_extra[2][15].mac.store(0, Relaxed);
        assert!(c.bulk_write_caps(last).is_none());
        c.offer_bulk_write_pages(&tail);
        c.clear_bulk_write_offer();
        assert!(!c.offers_bulk_writes());
        assert!(c.bulk_write_caps(last).is_none());
        assert_eq!(write_page_range(4, 64, 68, 64), Some(4..68));
        for (first, n, limit, window) in [
            (4, 64, 67, 64),
            (4, 65, 100, 64),
            (0, 32, 64, 16),
            (0, 32, 64, 48),
            (u32::MAX, 2, u32::MAX, 64),
        ] {
            assert_eq!(write_page_range(first, n, limit, window), None);
        }
        assert!(read_page_range(4, 64, 68, 64).is_none());
    }

    #[test]
    fn complete_grants_and_the_original_page_bound_every_read() {
        let control = Control::default();
        let cap = |id| CapToken {
            res_id: id,
            rights: crate::syscall::UnmappedRamModeV1::SharedData.rights(),
            mac: 3,
        };
        let first = cap(23);
        let extra = core::array::from_fn(|i| cap(24 + i as u32));
        control.offer_read_window(&extra);
        assert_eq!(control.read_window_offer.load(Relaxed), READ_WINDOW_OFFER);
        assert_eq!(control.read_window_caps(first), Some(extra));
        assert!(control.read_window_caps(cap(22)).is_none());
        control.extra_pages[4].mac.store(0, Relaxed);
        assert!(control.read_window_caps(first).is_none());
        control.offer_read_window(&extra);
        control.extra_pages[7].rights.store(0, Relaxed);
        assert!(control.read_window_caps(first).is_none());
        assert_eq!(read_page_range(4, 16, 20, 16), Some(4..20));
        for (first, count, slots, window) in [
            (5, 16, 20, 16),
            (0, 2, 20, 1),
            (0, 0, 20, 16),
            (0, 1, 20, 16),
            (0, 17, 20, 24),
            (u32::MAX, 2, u32::MAX, 16),
        ] {
            assert_eq!(read_page_range(first, count, slots, window), None);
        }
    }
}
