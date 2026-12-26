//! The package store read window: a read-only view of the package store
//! image's region of the desktop disk (`kagiroi-pkg-store-image-v1`, behind
//! the `/home` volume of [`super::persistent_pages`]), for LinuxCompat and the
//! IOOS image resolver behind it.
//!
//! One control page and a 1 MiB data window, both CPU-only shared RAM. One
//! provider (StorageOS) and one client (LinuxCompat) per boot; OrchestratorOS
//! projects the pages to StorageOS in the `/home` record
//! (`BOOTREC_HOME_PAGE_CAPS_V1`, after the two `/home` pages: [`HOME_RECORD_PAGES`],
//! [`split_home_record`]) and grants the same pages to LinuxCompat. Riding in
//! the `/home` record keeps the last free BootInfo record bit free and needs
//! no new allocation batch.
//!
//! The offer is one lifecycle message, the `/home` offer with the window's
//! first two pages (the control page and the first window page) beside the
//! two `/home` pages ([`offer_with_home`]), bound to both services and the
//! lifecycle generation like the `/home` offer. The other [`LISTED_CAPS`]
//! pages are listed by the provider in the first window page
//! ([`encode_cap_list`]) before it publishes `magic`; the client maps them
//! only if they continue the offered run ([`decode_cap_list`]) and it holds
//! their grants. The lifecycle transport holds one message at a time and the
//! directory does not watch it after the `/home` offer, so the window cannot
//! follow in messages of its own.
//!
//! The client asks for `length` bytes at `offset`, counted from the start of
//! the store region; the provider fills the window and answers. The region is
//! decided by the provider from the `/home` header, never by the client; the
//! provider answers only reads, and only inside the region
//! ([`check_request`]). The window carries bytes, not trust: the client holds
//! what it reads to the image's index (SHA-256 of every object) before use.
use core::sync::atomic::{AtomicU32, AtomicU64};

/// Control page, then the data window.
pub const CONTROL_PAGES: usize = 1;
pub const PAGE_BYTES: usize = 4096;
/// 1 MiB.
pub const WINDOW_PAGES: usize = 256;
pub const WINDOW_BYTES: usize = WINDOW_PAGES * PAGE_BYTES;
pub const CHANNEL_PAGES: usize = CONTROL_PAGES + WINDOW_PAGES;
/// Caps of a `/home` record (`BOOTREC_HOME_PAGE_CAPS_V1`) that also carries
/// the window: the two `/home` pages, then these [`CHANNEL_PAGES`].
pub const HOME_RECORD_PAGES: usize = super::persistent_pages::CHANNEL_PAGES + CHANNEL_PAGES;

/// Splits a `/home` record's caps into the `/home` pages and, when the record
/// carries it, the store window's pages. A record of any other length is
/// returned whole as `/home` pages, for the `/home` provider to judge.
pub fn split_home_record<T>(caps: &[T]) -> (&[T], Option<&[T]>) {
    if caps.len() == HOME_RECORD_PAGES {
        let (home, store) = caps.split_at(super::persistent_pages::CHANNEL_PAGES);
        (home, Some(store))
    } else {
        (caps, None)
    }
}
pub const MAGIC: u32 = u32::from_le_bytes(*b"KGSW");
pub const VERSION: u32 = 1;

/// Control states. A fresh page is 0: the provider lists the pages and
/// publishes `magic`; the client maps the whole window and moves 0 -> OFFERED;
/// the provider moves OFFERED -> IDLE. Then the client moves IDLE -> REQUEST;
/// the provider moves REQUEST -> REPLY (or CLOSED); the client moves
/// REPLY -> IDLE after copying.
pub const OFFERED: u32 = 1;
pub const IDLE: u32 = 2;
pub const REQUEST: u32 = 3;
pub const REPLY: u32 = 4;
pub const CLOSED: u32 = 5;

/// `Control::operation`. Only reads exist.
pub const READ: u32 = 1;

/// `Control::result`.
pub const OK: u32 = 0;
/// No store image region on this disk (no `/home` header, or nothing after it).
pub const NO_REGION: u32 = 1;
/// `length` is 0.
pub const EMPTY: u32 = 2;
/// `length` is more than [`WINDOW_BYTES`].
pub const TOO_LONG: u32 = 3;
/// `offset` is at or past the end of the region.
pub const OUT_OF_RANGE: u32 = 4;
/// The read starts inside the region and ends past it.
pub const CROSSES_END: u32 = 5;
/// The device failed.
pub const IO_ERROR: u32 = 6;
/// Not a read, or a request in a state other than REQUEST.
pub const INVALID: u32 = 7;

/// The control page. The provider writes `version`, `region_status`, `region_bytes` and the
/// page list, then `magic` (release); the client writes `generation` before
/// OFFERED and the request fields before REQUEST; the provider writes
/// `result` and `filled` before REPLY. Release/acquire on `magic` and `state`
/// publishes the fields and the window bytes.
#[repr(C, align(64))]
#[cfg_attr(test, derive(Default))]
pub struct Control {
    pub magic: AtomicU32,
    pub version: AtomicU32,
    pub state: AtomicU32,
    pub operation: AtomicU32,
    /// Lifecycle generation the window was offered under.
    pub generation: AtomicU64,
    /// Incremented by the client for every request; echoed in `answered`.
    pub sequence: AtomicU64,
    pub answered: AtomicU64,
    /// Byte offset in the store region.
    pub offset: AtomicU64,
    pub length: AtomicU32,
    pub result: AtomicU32,
    /// Bytes the provider put in the window (equal to `length` when OK).
    pub filled: AtomicU32,
    /// Initial probe, independent of subsequent request results. Only
    /// NO_REGION positively identifies a disk with no space after /home.
    /// Older providers leave this reserved word zero (unknown if length 0).
    pub region_status: AtomicU32,
    /// Length of the store region in bytes, published by the provider.
    pub region_bytes: AtomicU64,
    /// How many times the provider let another superblock become current
    /// since the start (release, after the device took it). The client looks
    /// at the superblocks again only when this moved, so an update is seen
    /// by programs without a restart and an ordinary read costs nothing more.
    pub switches: AtomicU64,
}

const _: () = assert!(core::mem::size_of::<Control>() <= PAGE_BYTES);
const _: () = assert!(core::mem::size_of::<Control>() == 128);

impl Control {
    /// Publish a fully prepared request only if the provider is still open.
    pub fn publish_request(&self) -> bool {
        use core::sync::atomic::Ordering::{Relaxed, Release};
        self.state
            .compare_exchange(IDLE, REQUEST, Release, Relaxed)
            .is_ok()
    }

    /// Release a copied or abandoned reply. A concurrent close is final.
    pub fn finish_reply(&self) -> bool {
        use core::sync::atomic::Ordering::{Relaxed, Release};
        self.state
            .compare_exchange(REPLY, IDLE, Release, Relaxed)
            .is_ok()
    }

    /// An absent store is an empty read-only mount. Never infer absence
    /// from a zero length alone, a failed request, or a closed channel.
    pub fn store_absent(&self) -> bool {
        use core::sync::atomic::Ordering::{Acquire, Relaxed};
        self.state.load(Acquire) == IDLE
            && self.magic.load(Acquire) == MAGIC
            && self.version.load(Relaxed) == VERSION
            && self.region_status.load(Relaxed) == NO_REGION
            && self.region_bytes.load(Relaxed) == 0
    }
}

/// The provider's decision on a request: OK, or why not.
pub const fn check_request(offset: u64, length: u32, region_bytes: Option<u64>) -> u32 {
    let Some(region) = region_bytes else {
        return NO_REGION;
    };
    if length == 0 {
        return EMPTY;
    }
    if length as usize > WINDOW_BYTES {
        return TOO_LONG;
    }
    if offset >= region {
        return OUT_OF_RANGE;
    }
    match offset.checked_add(length as u64) {
        Some(end) if end <= region => OK,
        _ => CROSSES_END,
    }
}

/// The one offer message: the `/home` offer's fields with four pages, the two
/// `/home` pages, then the window's control page and first window page.
/// magic(8) owner(4) client(4) generation(8) caps(16 each).
pub const HOME_OFFER_BYTES: usize = 24 + 16 * 4;
const HOME_OFFER_MAGIC: &[u8; 8] = b"KGPHSW01";

/// The `/home` offer carrying the window's first two pages. Both pairs must
/// be two adjacent CPU-only shared pages (the `/home` offer's rule).
pub fn offer_with_home(
    owner: u32,
    client: u32,
    generation: u64,
    home: &[crate::capability::CapToken; 2],
    window: &[crate::capability::CapToken; 2],
) -> Option<[u8; HOME_OFFER_BYTES]> {
    if owner == 0 || client == 0 || owner == client || generation == 0 {
        return None;
    }
    let home = super::workspace_pages::encode_caps(home);
    let window = super::workspace_pages::encode_caps(window);
    super::workspace_pages::decode_caps(&home)?;
    super::workspace_pages::decode_caps(&window)?;
    let mut out = [0; HOME_OFFER_BYTES];
    out[..8].copy_from_slice(HOME_OFFER_MAGIC);
    out[8..12].copy_from_slice(&owner.to_le_bytes());
    out[12..16].copy_from_slice(&client.to_le_bytes());
    out[16..24].copy_from_slice(&generation.to_le_bytes());
    out[24..56].copy_from_slice(&home);
    out[56..].copy_from_slice(&window);
    Some(out)
}

/// The `/home` pages and the window's first two pages, if `bytes` is exactly
/// what `owner` would send to `client` under `generation`.
#[allow(clippy::type_complexity)]
pub fn offered_with_home(
    bytes: &[u8],
    owner: u32,
    client: u32,
    generation: u64,
) -> Option<(
    [crate::capability::CapToken; 2],
    [crate::capability::CapToken; 2],
)> {
    let bytes: &[u8; HOME_OFFER_BYTES] = bytes.try_into().ok()?;
    let home = super::workspace_pages::decode_caps(bytes[24..56].try_into().ok()?)?;
    let window = super::workspace_pages::decode_caps(bytes[56..].try_into().ok()?)?;
    let again = offer_with_home(owner, client, generation, &home, &window)?;
    (again.as_slice() == bytes).then_some((home, window))
}

/// Pages after the offered two, listed in the first window page.
pub const LISTED_CAPS: usize = CHANNEL_PAGES - 2;
/// magic(8) count(4) reserved(4), then the caps (16 bytes each): one page.
pub const CAP_LIST_BYTES: usize = 16 + 16 * LISTED_CAPS;
const CAP_LIST_MAGIC: &[u8; 8] = b"KGSWCL01";
const _: () = assert!(CAP_LIST_BYTES <= PAGE_BYTES);

/// The list the provider writes at the start of the window: the caps of the
/// window's pages after the first window page, in order.
pub fn encode_cap_list(caps: &[crate::capability::CapToken]) -> Option<[u8; CAP_LIST_BYTES]> {
    if caps.len() != LISTED_CAPS
        || !caps.iter().all(|cap| is_shared_page(*cap))
        || caps
            .windows(2)
            .any(|pair| pair[0].res_id.checked_add(1) != Some(pair[1].res_id))
    {
        return None;
    }
    let mut out = [0; CAP_LIST_BYTES];
    out[..8].copy_from_slice(CAP_LIST_MAGIC);
    out[8..12].copy_from_slice(&(LISTED_CAPS as u32).to_le_bytes());
    for (cap, bytes) in caps.iter().zip(out[16..].chunks_exact_mut(16)) {
        bytes[..4].copy_from_slice(&cap.res_id.to_le_bytes());
        bytes[4..8].copy_from_slice(&cap.rights.to_le_bytes());
        bytes[8..].copy_from_slice(&cap.mac.to_le_bytes());
    }
    Some(out)
}

/// The listed caps, if they are CPU-only shared pages that continue the run
/// right after `first_window_page` (the offered second page). The list
/// carries locators, not authority: mapping still needs the client's grants.
pub fn decode_cap_list(
    bytes: &[u8; CAP_LIST_BYTES],
    first_window_page: crate::capability::CapToken,
) -> Option<[crate::capability::CapToken; LISTED_CAPS]> {
    if &bytes[..8] != CAP_LIST_MAGIC
        || u32::from_le_bytes(bytes[8..12].try_into().ok()?) as usize != LISTED_CAPS
        || bytes[12..16] != [0; 4]
    {
        return None;
    }
    let mut caps = [crate::capability::CapToken::empty(); LISTED_CAPS];
    let mut previous = first_window_page.res_id;
    for (cap, raw) in caps.iter_mut().zip(bytes[16..].chunks_exact(16)) {
        *cap = crate::capability::CapToken {
            res_id: u32::from_le_bytes(raw[..4].try_into().ok()?),
            rights: u32::from_le_bytes(raw[4..8].try_into().ok()?),
            mac: u64::from_le_bytes(raw[8..].try_into().ok()?),
        };
        if previous.checked_add(1) != Some(cap.res_id) || !is_shared_page(*cap) {
            return None;
        }
        previous = cap.res_id;
    }
    Some(caps)
}

/// A CPU-only shared RAM page (the rule of the `/home` and workspace offers).
fn is_shared_page(cap: crate::capability::CapToken) -> bool {
    cap.res_id != 0
        && cap.res_id >> 28 == 0
        && cap.mac != 0
        && cap.rights == crate::syscall::UnmappedRamModeV1::SharedData.rights()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::capability::CapToken;

    fn page(res_id: u32) -> CapToken {
        CapToken {
            res_id,
            rights: crate::syscall::UnmappedRamModeV1::SharedData.rights(),
            mac: 0x1000 + u64::from(res_id),
        }
    }

    #[test]
    fn neither_client_transition_can_undo_a_close() {
        use core::sync::atomic::Ordering::Relaxed;
        let c = Control::default();
        c.state.store(IDLE, Relaxed);
        assert!(c.publish_request());
        assert!(!c.publish_request());
        assert!(!c.finish_reply());
        c.state.store(REPLY, Relaxed);
        assert!(c.finish_reply());
        assert!(!c.finish_reply());
        c.state.store(CLOSED, Relaxed);
        assert!(!c.publish_request());
        assert!(!c.finish_reply());
        assert_eq!(c.state.load(Relaxed), CLOSED);
    }

    #[test]
    fn an_empty_store_needs_explicit_provider_confirmation() {
        use core::sync::atomic::Ordering::Relaxed;
        let c = Control::default();
        c.state.store(IDLE, Relaxed);
        c.magic.store(MAGIC, Relaxed);
        c.version.store(VERSION, Relaxed);
        c.result.store(NO_REGION, Relaxed);
        assert!(
            !c.store_absent(),
            "an old provider or a request answer is ambiguous"
        );
        c.region_status.store(IO_ERROR, Relaxed);
        assert!(!c.store_absent());
        c.region_status.store(NO_REGION, Relaxed);
        assert!(c.store_absent());
        c.region_bytes.store(512, Relaxed);
        assert!(!c.store_absent());
        c.region_bytes.store(0, Relaxed);
        c.version.store(VERSION + 1, Relaxed);
        assert!(!c.store_absent());
        c.version.store(VERSION, Relaxed);
        c.state.store(CLOSED, Relaxed);
        assert!(!c.store_absent());
    }

    #[test]
    fn requests_stay_inside_the_region_and_the_window() {
        let region = Some(10 * WINDOW_BYTES as u64);
        assert_eq!(check_request(0, 4096, region), OK);
        assert_eq!(check_request(0, WINDOW_BYTES as u32, region), OK);
        // The last byte of the region, and a read that ends exactly at the end.
        let end = 10 * WINDOW_BYTES as u64;
        assert_eq!(check_request(end - 1, 1, region), OK);
        assert_eq!(check_request(end - 4096, 4096, region), OK);
        // Out of range, crossing the end, length 0, longer than the window.
        assert_eq!(check_request(end, 1, region), OUT_OF_RANGE);
        assert_eq!(check_request(u64::MAX, 1, region), OUT_OF_RANGE);
        assert_eq!(check_request(end - 1, 2, region), CROSSES_END);
        assert_eq!(check_request(0, 0, region), EMPTY);
        assert_eq!(check_request(0, WINDOW_BYTES as u32 + 1, region), TOO_LONG);
        assert_eq!(check_request(0, 1, None), NO_REGION);
        // A huge offset that would wrap is out of range, not a wrap-around.
        assert_eq!(
            check_request(u64::MAX - 1, 4096, Some(u64::MAX)),
            CROSSES_END
        );
    }

    #[test]
    fn one_message_carries_the_home_pages_and_the_window_head() {
        let home = [page(40), page(41)];
        let head = [page(500), page(501)];
        let message = offer_with_home(1, 4102, 9, &home, &head).unwrap();
        assert_eq!(message.len(), HOME_OFFER_BYTES);
        assert_eq!(offered_with_home(&message, 1, 4102, 9), Some((home, head)));
        // Another generation, sender or receiver never yields the pages.
        assert_eq!(offered_with_home(&message, 1, 4102, 10), None);
        assert_eq!(offered_with_home(&message, 2, 4102, 9), None);
        assert_eq!(offered_with_home(&message, 1, 4103, 9), None);
        assert_eq!(
            offered_with_home(&message[..HOME_OFFER_BYTES - 1], 1, 4102, 9),
            None
        );
        let mut altered = message;
        altered[0] ^= 1;
        assert_eq!(offered_with_home(&altered, 1, 4102, 9), None);
        // The plain /home offer is not this message, and this is not it.
        let plain = crate::storage::persistent_pages::offer(1, 4102, 9, &home).unwrap();
        assert_eq!(offered_with_home(&plain, 1, 4102, 9), None);
        assert_eq!(
            crate::storage::persistent_pages::offered_caps(&message, 1, 4102, 9),
            None
        );
        for (owner, client, generation) in [(0, 4102, 9), (1, 0, 9), (1, 1, 9), (1, 4102, 0)] {
            assert!(offer_with_home(owner, client, generation, &home, &head).is_none());
        }
        // Pairs that are not adjacent, or not CPU-only shared data, are refused.
        assert!(offer_with_home(1, 4102, 9, &home, &[page(500), page(502)]).is_none());
        let mut device = page(501);
        device.rights ^= 1;
        assert!(offer_with_home(1, 4102, 9, &home, &[page(500), device]).is_none());
    }

    #[test]
    fn the_first_window_page_lists_the_rest_of_the_run() {
        let rest: [CapToken; LISTED_CAPS] = core::array::from_fn(|i| page(502 + i as u32));
        let list = encode_cap_list(&rest).unwrap();
        assert_eq!(list.len(), CAP_LIST_BYTES);
        assert!(CAP_LIST_BYTES <= PAGE_BYTES);
        assert_eq!(decode_cap_list(&list, page(501)), Some(rest));
        // The list must continue the offered run, right after its second page.
        assert_eq!(decode_cap_list(&list, page(500)), None);
        assert_eq!(decode_cap_list(&list, page(502)), None);
        // A short list, a gap, a device page, or a damaged header is refused.
        assert!(encode_cap_list(&rest[..LISTED_CAPS - 1]).is_none());
        let mut gap = rest;
        gap[7] = page(9000);
        assert!(encode_cap_list(&gap).is_none());
        let mut broken = list;
        broken[16 + 16 * 7] ^= 1;
        assert_eq!(decode_cap_list(&broken, page(501)), None);
        let mut device = list;
        device[16 + 16 * 3 + 4] ^= 1;
        assert_eq!(decode_cap_list(&device, page(501)), None);
        for at in [0, 8, 12] {
            let mut header = list;
            header[at] ^= 1;
            assert_eq!(decode_cap_list(&header, page(501)), None);
        }
    }
}
