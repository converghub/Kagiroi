//! Bounded first high-path ALLOC_AND_MAP EACCES per target full PID.
//! Observation only: no authority, retry policy, holder identity, or fatal proof.
pub const SYMBOL: &str = "KAGIROI_ALLOC_AND_MAP_FAILURE_V1";
pub const MAGIC: u64 = u64::from_le_bytes(*b"KAMFAIL1");
pub const VERSION: u64 = 1;
pub const BYTES: usize = 4096;
pub const HEADER_BYTES: usize = 128;
pub const RECORD_BYTES: usize = 192;
pub const CAPACITY: usize = 16;
pub const HEADER_WORDS: usize = HEADER_BYTES / 8;
pub const RECORD_WORDS: usize = RECORD_BYTES / 8;
#[repr(u64)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Site {
    Capture = 1,
    Revalidation = 2,
    Map = 3,
}
impl Site {
    fn decode(v: u64) -> Option<Self> {
        Some(match v {
            1 => Self::Capture,
            2 => Self::Revalidation,
            3 => Self::Map,
            _ => return None,
        })
    }
}
#[repr(u64)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AuthoritySite {
    InvalidPid = 1,
    ProcIdentity = 2,
    Root = 3,
    MappingIdentity = 4,
    IdentityMismatch = 5,
    UserAccess = 6,
    MappingGuard = 7,
    MutationContext = 8,
    Revalidation = 9,
    Range = 10,
    UserAccessReadersActive = 11,
    UserAccessBusy = 12,
}
impl AuthoritySite {
    fn decode(v: u64) -> Option<Self> {
        Some(match v {
            1 => Self::InvalidPid,
            2 => Self::ProcIdentity,
            3 => Self::Root,
            4 => Self::MappingIdentity,
            5 => Self::IdentityMismatch,
            6 => Self::UserAccess,
            7 => Self::MappingGuard,
            8 => Self::MutationContext,
            9 => Self::Revalidation,
            10 => Self::Range,
            11 => Self::UserAccessReadersActive,
            12 => Self::UserAccessBusy,
            _ => return None,
        })
    }
}
#[repr(u64)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MapSite {
    ResourcePublication = 1,
    Input = 2,
    ProcRecord = 3,
    PrepareRecord = 4,
    PrepareTransaction = 5,
    Range = 6,
    ReadDescriptor = 7,
    ExistingMapping = 8,
    PhysicalAlias = 9,
    RegisterRange = 10,
    BackingReceipt = 11,
    EncodeDescriptor = 12,
    StageLeaf = 13,
    Revalidation = 14,
    Apply = 15,
}
impl MapSite {
    fn decode(v: u64) -> Option<Self> {
        Some(match v {
            1 => Self::ResourcePublication,
            2 => Self::Input,
            3 => Self::ProcRecord,
            4 => Self::PrepareRecord,
            5 => Self::PrepareTransaction,
            6 => Self::Range,
            7 => Self::ReadDescriptor,
            8 => Self::ExistingMapping,
            9 => Self::PhysicalAlias,
            10 => Self::RegisterRange,
            11 => Self::BackingReceipt,
            12 => Self::EncodeDescriptor,
            13 => Self::StageLeaf,
            14 => Self::Revalidation,
            15 => Self::Apply,
            _ => return None,
        })
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Identity {
    pub root: u64,
    pub root_allocation_generation: u64,
    pub incarnation: u64,
    pub address_revision: u64,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Record {
    pub current_pid: u32,
    pub target_pid: u32,
    pub address: u64,
    pub permissions: u32,
    pub explicit_root_request: bool,
    pub site: Site,
    pub source_errno: Option<i64>,
    pub authority_site: Option<AuthoritySite>,
    pub map_site: Option<MapSite>,
    pub identity: Option<Identity>,
    pub counter: u64,
    pub frequency: u64,
}
impl Record {
    pub fn valid(self) -> bool {
        crate::proc::exact_pid_identity_is_valid_v1(self.current_pid)
            && crate::proc::exact_pid_identity_is_valid_v1(self.target_pid)
            && self.address != 0
            && self.address % 4096 == 0
            && self.address < 0x8000_0000_0000
            && self.permissions & !7 == 0
            && self.frequency != 0
            && self.source_errno.is_none_or(|v| v > 0 && v <= 4095)
            && self.identity.is_none_or(|v| {
                v.root != 0
                    && v.root % 4096 == 0
                    && v.root_allocation_generation != 0
                    && v.incarnation != 0
                    && v.address_revision != 0
            })
            && match self.site {
                Site::Capture => {
                    self.source_errno.is_some()
                        && self.authority_site.is_some()
                        && self.map_site.is_none()
                        && self.identity.is_none()
                }
                Site::Revalidation => {
                    self.source_errno.is_none()
                        && self.authority_site.is_none()
                        && self.map_site.is_none()
                        && self.identity.is_some()
                }
                Site::Map => {
                    self.source_errno.is_some()
                        && self.authority_site.is_none()
                        && self.map_site.is_some()
                        && self.identity.is_some()
                }
            }
    }
    pub fn words(self, ordinal: u64) -> [u64; RECORD_WORDS] {
        let mut w = [0; RECORD_WORDS];
        w[0] = ordinal;
        w[1] = self.current_pid as u64;
        w[2] = self.target_pid as u64;
        w[3] = self.address;
        w[4] = self.permissions as u64;
        w[5] = self.explicit_root_request as u64;
        w[6] = self.site as u64;
        w[7] = self.source_errno.unwrap_or(0) as u64;
        w[8] = self.authority_site.map_or(0, |s| s as u64);
        w[10] = self.map_site.map_or(0, |s| s as u64);
        if let Some(v) = self.identity {
            w[11] = 1;
            w[12] = v.root;
            w[13] = v.root_allocation_generation;
            w[14] = v.incarnation;
            w[15] = v.address_revision;
        }
        w[16] = self.counter;
        w[17] = self.frequency;
        w[18] = 13;
        w
    }
}
pub const fn initial_words() -> [u64; BYTES / 8] {
    let mut w = [0; BYTES / 8];
    w[1] = MAGIC;
    w[2] = VERSION | ((RECORD_BYTES as u64) << 32);
    w[3] = 1;
    w[8] = CAPACITY as u64;
    w[9] = RECORD_BYTES as u64;
    w[10] = HEADER_BYTES as u64;
    w
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Snapshot {
    pub records: [Option<Record>; CAPACITY],
    pub count: usize,
    pub loss: u64,
    pub ignored: u64,
    pub overflow: bool,
    pub counter_update_lost: bool,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Observation {
    Writing,
    Snapshot(Snapshot),
}
pub fn decode(bytes: &[u8]) -> Result<Observation, &'static str> {
    if bytes.len() != BYTES {
        return Err("alloc_map_size");
    }
    let word = |i: usize| u64::from_le_bytes(bytes[i * 8..i * 8 + 8].try_into().unwrap());
    let init = initial_words();
    if [1, 2, 3, 8, 9, 10].iter().any(|i| word(*i) != init[*i])
        || word(6) > 1
        || word(11) > 1
        || (12..HEADER_WORDS).any(|i| word(i) != 0)
        || bytes[HEADER_BYTES + CAPACITY * RECORD_BYTES..]
            .iter()
            .any(|v| *v != 0)
    {
        return Err("alloc_map_header_reserved");
    }
    if word(0) & 1 != 0 {
        return Ok(Observation::Writing);
    }
    let count = usize::try_from(word(7)).map_err(|_| "alloc_map_count")?;
    if count > CAPACITY {
        return Err("alloc_map_count");
    }
    let mut records = [None; CAPACITY];
    for index in 0..CAPACITY {
        let offset = HEADER_WORDS + index * RECORD_WORDS;
        let w = |i| word(offset + i);
        if index >= count {
            if (0..RECORD_WORDS).any(|i| w(i) != 0) {
                return Err("alloc_map_unclaimed");
            }
            continue;
        }
        if w(0) != index as u64 + 1
            || w(1) > u32::MAX as u64
            || w(2) > u32::MAX as u64
            || w(4) > u32::MAX as u64
            || w(5) > 1
            || w(9) != 0
            || w(11) > 1
            || w(18) != 13
            || (19..RECORD_WORDS).any(|i| w(i) != 0)
        {
            return Err("alloc_map_record_shape");
        }
        let identity = if w(11) == 1 {
            Some(Identity {
                root: w(12),
                root_allocation_generation: w(13),
                incarnation: w(14),
                address_revision: w(15),
            })
        } else {
            if (12..16).any(|i| w(i) != 0) {
                return Err("alloc_map_identity_presence");
            }
            None
        };
        let rec = Record {
            current_pid: w(1) as u32,
            target_pid: w(2) as u32,
            address: w(3),
            permissions: w(4) as u32,
            explicit_root_request: w(5) != 0,
            site: Site::decode(w(6)).ok_or("alloc_map_site")?,
            source_errno: if w(7) == 0 { None } else { Some(w(7) as i64) },
            authority_site: if w(8) == 0 {
                None
            } else {
                Some(AuthoritySite::decode(w(8)).ok_or("alloc_map_authority_site")?)
            },
            map_site: if w(10) == 0 {
                None
            } else {
                Some(MapSite::decode(w(10)).ok_or("alloc_map_map_site")?)
            },
            identity,
            counter: w(16),
            frequency: w(17),
        };
        if !rec.valid()
            || records[..index]
                .iter()
                .flatten()
                .any(|p: &Record| p.target_pid == rec.target_pid)
        {
            return Err("alloc_map_record_binding");
        }
        records[index] = Some(rec);
    }
    if word(0) == 0 && (count != 0 || word(4) != 0 || word(5) != 0 || word(6) != 0 || word(11) != 0)
    {
        return Err("alloc_map_empty_mutated");
    }
    Ok(Observation::Snapshot(Snapshot {
        records,
        count,
        loss: word(4),
        ignored: word(5),
        overflow: word(6) != 0,
        counter_update_lost: word(11) != 0,
    }))
}
#[cfg(test)]
mod tests {
    use super::*;
    fn bytes(w: [u64; BYTES / 8]) -> [u8; BYTES] {
        let mut b = [0; BYTES];
        for (i, v) in w.iter().enumerate() {
            b[i * 8..i * 8 + 8].copy_from_slice(&v.to_le_bytes());
        }
        b
    }
    pub(super) fn record() -> Record {
        Record {
            current_pid: 2,
            target_pid: 2,
            address: 0x318001000,
            permissions: 3,
            explicit_root_request: false,
            site: Site::Map,
            source_errno: Some(12),
            authority_site: None,
            map_site: Some(MapSite::PrepareRecord),
            identity: Some(Identity {
                root: 0x60000000,
                root_allocation_generation: 1,
                incarnation: 2,
                address_revision: 1,
            }),
            counter: 123,
            frequency: 24000000,
        }
    }
    #[test]
    fn alloc_map_strict_wire_preserves_errno_and_presence() {
        let mut w = initial_words();
        assert!(matches!(
            decode(&bytes(w)),
            Ok(Observation::Snapshot(Snapshot { count: 0, .. }))
        ));
        let r = record();
        w[0] = 2;
        w[7] = 1;
        w[HEADER_WORDS..HEADER_WORDS + RECORD_WORDS].copy_from_slice(&r.words(1));
        assert!(matches!(decode(&bytes(w)),Ok(Observation::Snapshot(s)) if s.records[0]==Some(r)));
        for (offset, value) in [
            (1, u64::MAX),
            (2, 2),
            (HEADER_WORDS + 2, 0x80000002),
            (HEADER_WORDS + 6, 4),
            (HEADER_WORDS + 7, 0),
            (HEADER_WORDS + 10, 16),
            (HEADER_WORDS + 11, 0),
            (HEADER_WORDS + 18, 12),
            (HEADER_WORDS + 19, 1),
            (HEADER_WORDS + RECORD_WORDS, 1),
        ] {
            let mut bad = w;
            bad[offset] = value;
            assert!(decode(&bytes(bad)).is_err(), "offset {offset}");
        }
        w[0] = 3;
        assert_eq!(decode(&bytes(w)), Ok(Observation::Writing));
    }
}
