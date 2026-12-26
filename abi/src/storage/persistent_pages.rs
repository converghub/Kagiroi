//! Sector bounds for the persistent volume appended to a Dawn desktop disk.
//! StorageOS serves logical pages only inside this extent. The libOS owns
//! checkpoint and journal interpretation.
use core::sync::atomic::{AtomicU32, AtomicU64};
use sha2::{Digest, Sha256};

pub const CHANNEL_PAGES: usize = 2;
pub const IDLE: u32 = 1;
pub const REQUEST: u32 = 2;
pub const REPLY: u32 = 3;
pub const CLOSED: u32 = 4;

/// One producer and one provider per boot. The second page is the entire
/// transfer window. Release/acquire on state publishes the fields and bytes.
#[repr(C)]
pub struct Control {
    pub state: AtomicU32,
    pub pages: AtomicU32,
    pub sequence: AtomicU64,
    pub operation: AtomicU32,
    pub page: AtomicU32,
    pub result: AtomicU32,
}

const _: () = assert!(core::mem::size_of::<Control>() <= PAGE_BYTES);

pub const PAGE_BYTES: usize = 4096;
pub const SECTORS_PER_PAGE: u64 = (PAGE_BYTES / super::build_volume::SECTOR) as u64;
pub const FIRST_LBA: u64 = super::build_volume::HEADER_LBA;
pub const MAGIC: &[u8; 8] = b"KGPV0001";
pub const VERSION: u32 = 1;

/// Authenticated service-admission message carrying only the two data-page
/// locators. The recipient must independently hold the grants to map them.
pub const OFFER_BYTES: usize = 56;
const OFFER_MAGIC: &[u8; 8] = b"KGPHOF01";

pub fn offer(
    owner: u32,
    client: u32,
    generation: u64,
    caps: &[crate::capability::CapToken; 2],
) -> Option<[u8; OFFER_BYTES]> {
    if owner == 0 || client == 0 || owner == client || generation == 0 {
        return None;
    }
    let tokens = super::workspace_pages::encode_caps(caps);
    super::workspace_pages::decode_caps(&tokens)?;
    let mut out = [0; OFFER_BYTES];
    out[..8].copy_from_slice(OFFER_MAGIC);
    out[8..12].copy_from_slice(&owner.to_le_bytes());
    out[12..16].copy_from_slice(&client.to_le_bytes());
    out[16..24].copy_from_slice(&generation.to_le_bytes());
    out[24..].copy_from_slice(&tokens);
    Some(out)
}

pub fn offered_caps(
    bytes: &[u8],
    owner: u32,
    client: u32,
    generation: u64,
) -> Option<[crate::capability::CapToken; 2]> {
    let bytes: &[u8; OFFER_BYTES] = bytes.try_into().ok()?;
    let caps = super::workspace_pages::decode_caps(bytes[24..].try_into().ok()?)?;
    (offer(owner, client, generation, &caps)?.as_slice() == bytes).then_some(caps)
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct PageExtent {
    pages: u32,
}

impl PageExtent {
    /// The first sector contains the format, geometry and digest also present
    /// in the duplicate superblock. Never derive the upper bound from free
    /// space after a volume or serve the legacy desktop prefix.
    pub fn from_header(sector: &[u8], disk_sectors: u64) -> Option<Self> {
        const BODY: usize = 40;
        if sector.get(..8)? != MAGIC
            || u32::from_le_bytes(sector.get(8..12)?.try_into().ok()?) != VERSION
            || sector.get(BODY..BODY + 32)? != &Sha256::digest(sector.get(..BODY)?)[..]
        {
            return None;
        }
        let pages = u32::from_le_bytes(sector.get(12..16)?.try_into().ok()?);
        let end = FIRST_LBA.checked_add(u64::from(pages) * SECTORS_PER_PAGE)?;
        (pages >= 2 && end <= disk_sectors).then_some(Self { pages })
    }

    pub const fn pages(self) -> u32 {
        self.pages
    }

    pub fn page_lba(self, page: u32) -> Option<u64> {
        (page < self.pages).then(|| FIRST_LBA + u64::from(page) * SECTORS_PER_PAGE)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extent_stops_at_the_claimed_end_even_on_a_larger_disk() {
        let mut header = [0u8; 512];
        header[..8].copy_from_slice(MAGIC);
        header[8..12].copy_from_slice(&VERSION.to_le_bytes());
        header[12..16].copy_from_slice(&64u32.to_le_bytes());
        let checksum = Sha256::digest(&header[..40]);
        header[40..72].copy_from_slice(&checksum);
        let end = FIRST_LBA + 64 * SECTORS_PER_PAGE;
        let extent = PageExtent::from_header(&header, end + 100).unwrap();
        assert_eq!(extent.pages(), 64);
        assert_eq!(extent.page_lba(0), Some(FIRST_LBA));
        assert_eq!(extent.page_lba(63), Some(end - SECTORS_PER_PAGE));
        assert_eq!(extent.page_lba(64), None);
        assert!(PageExtent::from_header(&header, end - 1).is_none());
        header[12] ^= 1;
        assert!(PageExtent::from_header(&header, end).is_none());
        assert!(PageExtent::from_header(&header[..39], end).is_none());
    }

    #[test]
    fn offer_binds_both_services_the_generation_and_two_adjacent_shared_pages() {
        let rights = crate::syscall::UnmappedRamModeV1::SharedData.rights();
        let page = |res_id| crate::capability::CapToken {
            res_id,
            rights,
            mac: 7,
        };
        let caps = [page(40), page(41)];
        let message = offer(1, 4102, 9, &caps).unwrap();
        assert_eq!(offered_caps(&message, 1, 4102, 9), Some(caps));
        // Another generation, sender or receiver never yields the pages.
        assert_eq!(offered_caps(&message, 1, 4102, 10), None);
        assert_eq!(offered_caps(&message, 2, 4102, 9), None);
        assert_eq!(offered_caps(&message, 1, 4103, 9), None);
        assert_eq!(offered_caps(&message[..OFFER_BYTES - 1], 1, 4102, 9), None);
        let mut altered = message;
        altered[0] ^= 1;
        assert_eq!(offered_caps(&altered, 1, 4102, 9), None);
        for (owner, client, generation) in [(0, 4102, 9), (1, 0, 9), (1, 1, 9), (1, 4102, 0)] {
            assert!(offer(owner, client, generation, &caps).is_none());
        }
        // Pages that are not CPU-only shared data, or not adjacent, are refused.
        assert!(offer(1, 4102, 9, &[page(40), page(42)]).is_none());
        let mut device = page(41);
        device.rights ^= 1;
        assert!(offer(1, 4102, 9, &[page(40), device]).is_none());
    }
}
