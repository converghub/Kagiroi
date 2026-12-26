//! One first native-service allocator failure, read only after the guest pauses.
//! This is a diagnostic wire, not a Kernel syscall or an allocation history.

pub const SYMBOL: &str = "KAGIROI_NATIVE_HEAP_FAILURE_V1";
pub const BYTES: usize = 4096;
pub const RECORD_BYTES: usize = 192;
pub const MAGIC: &[u8; 8] = b"KSHFAIL1";

#[repr(u64)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Site {
    InvalidGeometry = 1,
    RequestOutsideWindow = 2,
    RequestOverflow = 3,
    GrowthCapacity = 4,
    Mapping = 5,
    PreviousMapping = 6,
    NoFitAfterGrowth = 7,
}

impl Site {
    fn from_raw(value: u64) -> Option<Self> {
        Some(match value {
            1 => Self::InvalidGeometry,
            2 => Self::RequestOutsideWindow,
            3 => Self::RequestOverflow,
            4 => Self::GrowthCapacity,
            5 => Self::Mapping,
            6 => Self::PreviousMapping,
            7 => Self::NoFitAfterGrowth,
            _ => return None,
        })
    }
}

#[repr(u64)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MapResultKind {
    RtStatus = 1,
    UnexpectedSuccess = 2,
    UnsupportedPlatform = 3,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MapFailure {
    /// False means a sticky earlier grow failure, not a new syscall in the
    /// allocation whose request size/alignment this record describes.
    pub attempted_in_this_allocation: bool,
    pub address: u64,
    pub kind: MapResultKind,
    pub unexpected_success: u64,
    pub errno: i64,
    pub flags: u64,
    pub trace_id: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Record {
    pub request_size: u64,
    pub request_align: u64,
    pub base: u64,
    pub limit: u64,
    pub mapped: u64,
    pub heap_used: u64,
    pub heap_free: u64,
    pub heap_size: u64,
    pub site: Site,
    pub growth_failed: bool,
    pub map: Option<MapFailure>,
}

pub const fn initial_record() -> [u8; RECORD_BYTES] {
    let mut bytes = [0; RECORD_BYTES];
    let mut n = 0;
    while n < 8 {
        bytes[8 + n] = MAGIC[n];
        n += 1;
    }
    bytes[16] = 1;
    bytes[20] = RECORD_BYTES as u8;
    bytes
}

impl Record {
    /// The publisher owns the single transition 0 -> 1 -> 2. The body is
    /// always retained, including a malformed scalar combination for which
    /// the decoder reports Invalid rather than inventing a valid failure.
    pub fn encode(self) -> [u8; RECORD_BYTES] {
        let mut b = initial_record();
        let mut put = |offset: usize, value: u64| {
            b[offset..offset + 8].copy_from_slice(&value.to_le_bytes());
        };
        put(0, 2);
        for (offset, value) in [
            (24, self.request_size),
            (32, self.request_align),
            (40, self.base),
            (48, self.limit),
            (56, self.mapped),
            (64, self.heap_used),
            (72, self.heap_free),
            (80, self.heap_size),
            (88, self.site as u64),
            (96, u64::from(self.growth_failed)),
        ] {
            put(offset, value);
        }
        if let Some(map) = self.map {
            put(
                104,
                if map.attempted_in_this_allocation {
                    1
                } else {
                    2
                },
            );
            put(112, map.address);
            put(120, map.kind as u64);
            put(128, map.unexpected_success);
            put(136, map.errno as u64);
            put(144, map.flags);
            put(152, map.trace_id);
        }
        b
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Observation {
    Empty,
    Writing,
    Complete(Record),
}

pub fn decode(bytes: &[u8]) -> Result<Observation, &'static str> {
    if bytes.len() != BYTES {
        return Err("heap_failure_size");
    }
    if &bytes[8..16] != MAGIC
        || bytes[16..20] != 1u32.to_le_bytes()
        || bytes[20..24] != (RECORD_BYTES as u32).to_le_bytes()
        || bytes[160..].iter().any(|v| *v != 0)
    {
        return Err("heap_failure_header_or_reserved");
    }
    let word = |offset: usize| u64::from_le_bytes(bytes[offset..offset + 8].try_into().unwrap());
    match word(0) {
        0 => {
            return (bytes[..RECORD_BYTES] == initial_record())
                .then_some(Observation::Empty)
                .ok_or("heap_failure_unpublished_body");
        }
        1 => return Ok(Observation::Writing),
        2 => {}
        _ => return Err("heap_failure_publication"),
    }
    let site = Site::from_raw(word(88)).ok_or("heap_failure_site")?;
    let growth_failed = match word(96) {
        0 => false,
        1 => true,
        _ => return Err("heap_failure_growth_flag"),
    };
    let map = match word(104) {
        0 if bytes[112..160].iter().all(|v| *v == 0) => None,
        origin @ (1 | 2) => {
            let kind = match word(120) {
                1 => MapResultKind::RtStatus,
                2 => MapResultKind::UnexpectedSuccess,
                3 => MapResultKind::UnsupportedPlatform,
                _ => return Err("heap_failure_map_kind"),
            };
            let map = MapFailure {
                attempted_in_this_allocation: origin == 1,
                address: word(112),
                kind,
                unexpected_success: word(128),
                errno: word(136) as i64,
                flags: word(144),
                trace_id: word(152),
            };
            if map.address == 0
                || map.address % 4096 != 0
                || match kind {
                    MapResultKind::RtStatus => {
                        map.errno <= 0 || map.flags & 1 == 0 || map.unexpected_success != 0
                    }
                    MapResultKind::UnexpectedSuccess => {
                        map.unexpected_success == 0
                            || map.errno != 0
                            || map.flags != 0
                            || map.trace_id != 0
                    }
                    MapResultKind::UnsupportedPlatform => {
                        map.unexpected_success != 0
                            || map.errno != 0
                            || map.flags != 0
                            || map.trace_id != 0
                    }
                }
            {
                return Err("heap_failure_map_shape");
            }
            Some(map)
        }
        _ => return Err("heap_failure_map_validity"),
    };
    let record = Record {
        request_size: word(24),
        request_align: word(32),
        base: word(40),
        limit: word(48),
        mapped: word(56),
        heap_used: word(64),
        heap_free: word(72),
        heap_size: word(80),
        site,
        growth_failed,
        map,
    };
    if record.request_align == 0
        || !record.request_align.is_power_of_two()
        || record.limit == 0
        || record.limit % 4096 != 0
        || record.base == 0
        || record.base % 4096 != 0
        || record.base.checked_add(record.limit).is_none()
        || record.mapped > record.limit
        || record.mapped % 4096 != 0
        || record.heap_size > record.mapped
        || record.heap_used.checked_add(record.heap_free) != Some(record.heap_size)
        || (matches!(site, Site::Mapping | Site::PreviousMapping) && map.is_none())
        || map.is_some_and(|map| map.attempted_in_this_allocation != matches!(site, Site::Mapping))
        || (map.is_some() && !growth_failed)
        || map.is_some_and(|map| {
            record.base.checked_add(record.mapped) != Some(map.address)
                || record.mapped >= record.limit
        })
    {
        return Err("heap_failure_scalar_shape");
    }
    Ok(Observation::Complete(record))
}

#[cfg(test)]
mod tests {
    use super::{BYTES, Observation, RECORD_BYTES, Record, Site, decode, initial_record};

    fn fixture(record: Record) -> [u8; BYTES] {
        let mut bytes = [0; BYTES];
        bytes[..RECORD_BYTES].copy_from_slice(&record.encode());
        bytes
    }

    fn sample() -> Record {
        Record {
            request_size: 8192,
            request_align: 16,
            base: 0x318000000,
            limit: 32768,
            mapped: 32768,
            heap_used: 28672,
            heap_free: 4096,
            heap_size: 32768,
            site: Site::GrowthCapacity,
            growth_failed: false,
            map: None,
        }
    }

    #[test]
    fn empty_writing_complete_and_invalid_are_distinct() {
        let mut bytes = [0; BYTES];
        bytes[..RECORD_BYTES].copy_from_slice(&initial_record());
        assert_eq!(decode(&bytes), Ok(Observation::Empty));
        bytes[0] = 1;
        bytes[24] = 17;
        assert_eq!(decode(&bytes), Ok(Observation::Writing));
        assert_eq!(
            decode(&fixture(sample())),
            Ok(Observation::Complete(sample()))
        );
        for offset in [8, 16, 20, 160, BYTES - 1] {
            let mut bad = fixture(sample());
            bad[offset] ^= 1;
            assert!(decode(&bad).is_err());
        }
        bytes[0] = 0;
        assert!(decode(&bytes).is_err());
        bytes[0] = 3;
        assert!(decode(&bytes).is_err());
        assert!(decode(&bytes[..BYTES - 1]).is_err());
    }
}
