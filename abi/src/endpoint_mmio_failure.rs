//! Bounded first returned UNPROJECT failure per observed request key.
//! Scalars and caller pointers are diagnostics, never capability authority.
pub const SYMBOL: &str = "KAGIROI_ENDPOINT_MMIO_FAILURE_V1";
pub const MAGIC: u64 = u64::from_le_bytes(*b"KEMFAIL1");
pub const VERSION: u64 = 1;
pub const BYTES: usize = 4096;
pub const HEADER_BYTES: usize = 128;
pub const RECORD_BYTES: usize = 240;
pub const CAPACITY: usize = 16;
pub const HEADER_WORDS: usize = HEADER_BYTES / 8;
pub const RECORD_WORDS: usize = RECORD_BYTES / 8;

macro_rules! sites {
    ($name:ident { $($variant:ident = $value:literal => $text:literal),+ $(,)? }) => {
        #[repr(u64)]
        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
        pub enum $name { $($variant = $value),+ }
        impl $name {
            pub fn decode(value: u64) -> Option<Self> {
                Some(match value { $($value => Self::$variant,)+ _ => return None })
            }
            pub const fn name(self) -> &'static str {
                match self { $(Self::$variant => $text,)+ }
            }
        }
    };
}
sites!(Site {
    Issuer = 1 => "issuer", Arguments = 2 => "arguments", UserCopy = 3 => "usercopy",
    RequestShape = 4 => "request_shape", RootRequest = 5 => "root_request",
    AddressCapture = 6 => "address_capture", RootAuthority = 7 => "root_authority",
    RootRevalidation = 8 => "root_revalidation", IommuRuntime = 9 => "iommu_runtime",
    IommuProbe = 10 => "iommu_probe", IommuRoot = 11 => "iommu_root",
    IommuProjection = 12 => "iommu_projection", Memory = 13 => "memory",
    IommuCaller = 14 => "iommu_caller",
});
sites!(CaptureSite {
    InvalidPid = 1 => "invalid_pid", ProcIdentity = 2 => "proc_identity",
    Root = 3 => "root", MappingIdentity = 4 => "mapping_identity",
    IdentityMismatch = 5 => "identity_mismatch", UserAccess = 6 => "user_access",
    MappingGuard = 7 => "mapping_guard", MutationContext = 8 => "mutation_context",
    Revalidation = 9 => "revalidation", Range = 10 => "range",
    UserAccessReadersActive = 11 => "user_access_readers_active",
    UserAccessBusy = 12 => "user_access_busy",
});
sites!(MemorySite {
    Authorization = 1 => "authorization", ProcRecord = 2 => "proc_record",
    CloneRecord = 3 => "clone_record", PrepareTransaction = 4 => "prepare_transaction",
    LeafGeometry = 5 => "leaf_geometry", Receipt = 6 => "receipt",
    EncodeDescriptor = 7 => "encode_descriptor", ReadDescriptor = 8 => "read_descriptor",
    DescriptorMismatch = 9 => "descriptor_mismatch", StageLeaf = 10 => "stage_leaf",
    TakeReceipt = 11 => "take_receipt", RemoveRange = 12 => "remove_range",
    Apply = 13 => "apply_returned_error",
});
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Request {
    pub iommu_root: u32,
    pub endpoint: u32,
    pub target_root: u32,
    pub generation: u64,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Identity {
    pub pid: u32,
    pub root: u64,
    pub root_allocation_generation: u64,
    pub incarnation: u64,
    pub address_revision: u64,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Record {
    pub issuer: Option<u32>,
    pub operation: u64,
    pub input: u64,
    pub request: Option<Request>,
    pub site: Site,
    /// The unchanged, negative syscall return value.
    pub status: i64,
    /// Magnitude of the original Errno, before outer status projection.
    pub source_errno: Option<i64>,
    pub capture_site: Option<CaptureSite>,
    pub memory_site: Option<MemorySite>,
    pub page_ordinal: Option<u64>,
    /// Present only after actual architecture authority was acquired.
    pub identity: Option<Identity>,
    pub apply_attempted: bool,
    pub counter: u64,
    pub frequency: u64,
}
impl Record {
    pub const fn new(input: u64) -> Self {
        Self {
            issuer: None,
            operation: 2,
            input,
            request: None,
            site: Site::Issuer,
            status: 0,
            source_errno: None,
            capture_site: None,
            memory_site: None,
            page_ordinal: None,
            identity: None,
            apply_attempted: false,
            counter: 0,
            frequency: 0,
        }
    }
    pub fn valid(self) -> bool {
        self.operation == crate::endpoint_mmio::UNPROJECT as u64
            && (-4095..=-1).contains(&self.status)
            && self.frequency != 0
            && ((self.site == Site::Issuer && self.issuer.is_none())
                || (self.site != Site::Issuer
                    && self
                        .issuer
                        .is_some_and(crate::proc::exact_pid_identity_is_valid_v1)))
            && self.source_errno.is_none_or(|n| (1..=4095).contains(&n))
            && (self.site == Site::AddressCapture) == self.capture_site.is_some()
            && (self.site == Site::Memory) == self.memory_site.is_some()
            && self.request.is_some()
                == !matches!(self.site, Site::Issuer | Site::Arguments | Site::UserCopy)
            && self.request.is_none_or(|r| {
                self.site == Site::RequestShape
                    || (r.iommu_root != 0
                        && r.endpoint != 0
                        && r.target_root != 0
                        && r.generation != 0)
            })
            && self.identity.is_some()
                == matches!(
                    self.site,
                    Site::RootAuthority
                        | Site::RootRevalidation
                        | Site::IommuCaller
                        | Site::IommuRuntime
                        | Site::IommuProbe
                        | Site::IommuRoot
                        | Site::IommuProjection
                        | Site::Memory
                )
            && self.identity.is_none_or(|i| {
                crate::proc::exact_pid_identity_is_valid_v1(i.pid)
                    && i.root != 0
                    && i.root % 4096 == 0
                    && i.root_allocation_generation != 0
                    && i.incarnation != 0
                    && i.address_revision != 0
            })
            && self.apply_attempted == (self.memory_site == Some(MemorySite::Apply))
            && self.page_ordinal.is_some()
                == matches!(
                    self.memory_site,
                    Some(
                        MemorySite::LeafGeometry
                            | MemorySite::Receipt
                            | MemorySite::EncodeDescriptor
                            | MemorySite::ReadDescriptor
                            | MemorySite::DescriptorMismatch
                            | MemorySite::StageLeaf
                            | MemorySite::TakeReceipt
                    )
                )
            && self
                .page_ordinal
                .is_none_or(|i| i < crate::endpoint_mmio::MAX_PAGES as u64)
            && (matches!(
                self.site,
                Site::RootRequest | Site::AddressCapture | Site::RootAuthority | Site::Memory
            ) == self.source_errno.is_some())
    }
    /// No identity reconstruction: the key contains only actual input data.
    pub fn key(self) -> [u64; 8] {
        let r = self.request;
        [
            self.issuer.map_or(0, u64::from),
            self.operation,
            self.input,
            u64::from(r.is_some()),
            r.map_or(0, |r| r.iommu_root as u64),
            r.map_or(0, |r| r.endpoint as u64),
            r.map_or(0, |r| r.target_root as u64),
            r.map_or(0, |r| r.generation),
        ]
    }
    pub fn words(self, ordinal: u64) -> [u64; RECORD_WORDS] {
        let mut w = [0; RECORD_WORDS];
        w[0] = ordinal;
        w[1] = u64::from(self.issuer.is_some())
            | (u64::from(self.request.is_some()) << 1)
            | (u64::from(self.identity.is_some()) << 2)
            | (u64::from(self.source_errno.is_some()) << 3)
            | (u64::from(self.page_ordinal.is_some()) << 4)
            | (u64::from(self.apply_attempted) << 5);
        w[2] = self.issuer.map_or(0, u64::from);
        w[3] = self.operation;
        w[4] = self.input;
        w[5] = self.site as u64;
        w[6] = self.status as u64;
        w[7] = self.source_errno.unwrap_or(0) as u64;
        w[8] = self.capture_site.map_or(0, |s| s as u64);
        w[9] = self.memory_site.map_or(0, |s| s as u64);
        w[10] = self.page_ordinal.unwrap_or(0);
        if let Some(r) = self.request {
            w[11] = r.iommu_root as u64;
            w[12] = r.endpoint as u64;
            w[13] = r.target_root as u64;
            w[14] = r.generation;
        }
        if let Some(i) = self.identity {
            w[15] = i.pid as u64;
            w[16] = i.root;
            w[17] = i.root_allocation_generation;
            w[18] = i.incarnation;
            w[19] = i.address_revision;
        }
        w[20] = self.counter;
        w[21] = self.frequency;
        w
    }
    pub fn from_words(w: [u64; RECORD_WORDS]) -> Option<Self> {
        if w[0] == 0
            || w[1] & !63 != 0
            || w[22..].iter().any(|n| *n != 0)
            || [2, 11, 12, 13, 15].iter().any(|i| w[*i] > u32::MAX as u64)
        {
            return None;
        }
        for (bit, range) in [(1, 2..3), (2, 11..15), (4, 15..20), (8, 7..8), (16, 10..11)] {
            if w[1] & bit == 0 && w[range].iter().any(|n| *n != 0) {
                return None;
            }
        }
        let r = Self {
            issuer: (w[1] & 1 != 0).then_some(w[2] as u32),
            operation: w[3],
            input: w[4],
            request: (w[1] & 2 != 0).then_some(Request {
                iommu_root: w[11] as u32,
                endpoint: w[12] as u32,
                target_root: w[13] as u32,
                generation: w[14],
            }),
            site: Site::decode(w[5])?,
            status: w[6] as i64,
            source_errno: (w[1] & 8 != 0).then_some(w[7] as i64),
            capture_site: if w[8] == 0 {
                None
            } else {
                Some(CaptureSite::decode(w[8])?)
            },
            memory_site: if w[9] == 0 {
                None
            } else {
                Some(MemorySite::decode(w[9])?)
            },
            page_ordinal: (w[1] & 16 != 0).then_some(w[10]),
            identity: (w[1] & 4 != 0).then_some(Identity {
                pid: w[15] as u32,
                root: w[16],
                root_allocation_generation: w[17],
                incarnation: w[18],
                address_revision: w[19],
            }),
            apply_attempted: w[1] & 32 != 0,
            counter: w[20],
            frequency: w[21],
        };
        r.valid().then_some(r)
    }
}
pub const fn initial_words() -> [u64; BYTES / 8] {
    let mut w = [0; BYTES / 8];
    w[1] = MAGIC;
    w[2] = VERSION;
    w[3] = BYTES as u64;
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
pub fn decode(b: &[u8]) -> Result<Observation, &'static str> {
    if b.len() != BYTES {
        return Err("endpoint_failure_size");
    }
    let word = |i: usize| u64::from_le_bytes(b[i * 8..i * 8 + 8].try_into().unwrap());
    let initial = initial_words();
    if [1, 2, 3, 8, 9, 10].iter().any(|i| word(*i) != initial[*i])
        || word(6) > 1
        || word(11) > 1
        || (12..HEADER_WORDS).any(|i| word(i) != 0)
        || b[HEADER_BYTES + CAPACITY * RECORD_BYTES..]
            .iter()
            .any(|v| *v != 0)
    {
        return Err("endpoint_failure_header");
    }
    if word(0) & 1 != 0 {
        return Ok(Observation::Writing);
    }
    if word(7) > CAPACITY as u64 {
        return Err("endpoint_failure_count");
    }
    let count = word(7) as usize;
    let mut records = [None; CAPACITY];
    for i in 0..CAPACITY {
        let mut row = [0; RECORD_WORDS];
        for (j, v) in row.iter_mut().enumerate() {
            *v = word(HEADER_WORDS + i * RECORD_WORDS + j);
        }
        if i >= count {
            if row.iter().any(|v| *v != 0) {
                return Err("endpoint_failure_unused");
            }
            continue;
        }
        if row[0] != i as u64 + 1 {
            return Err("endpoint_failure_ordinal");
        }
        let record = Record::from_words(row).ok_or("endpoint_failure_record")?;
        if records[..i]
            .iter()
            .flatten()
            .any(|r: &Record| r.key() == record.key())
        {
            return Err("endpoint_failure_duplicate");
        }
        records[i] = Some(record);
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
    fn bytes(record: Record) -> [u8; BYTES] {
        let mut w = initial_words();
        w[0] = 2;
        w[7] = 1;
        w[HEADER_WORDS..HEADER_WORDS + RECORD_WORDS].copy_from_slice(&record.words(1));
        let mut b = [0; BYTES];
        for (i, v) in w.iter().enumerate() {
            b[i * 8..i * 8 + 8].copy_from_slice(&v.to_le_bytes());
        }
        b
    }
    #[test]
    fn endpoint_failure_strict_presence_old_version_and_reserved_rejection() {
        let mut r = Record::new(3);
        r.site = Site::Issuer;
        r.status = -1;
        r.frequency = 24;
        let good = bytes(r);
        assert!(decode(&good).is_ok());
        for issuer in [0, 4101, u32::MAX] {
            let mut bad = r;
            bad.issuer = Some(issuer);
            assert!(!bad.valid());
            assert!(decode(&bytes(bad)).is_err());
        }
        for (index, value) in [
            (2usize, 2u64),
            (HEADER_WORDS + 1, 1),
            (HEADER_WORDS + 11, 1),
            (HEADER_WORDS + 22, 1),
            (7, u64::MAX),
        ] {
            let mut b = good;
            b[index * 8..index * 8 + 8].copy_from_slice(&value.to_le_bytes());
            assert!(decode(&b).is_err());
        }
        let mut writing = good;
        writing[..8].copy_from_slice(&3u64.to_le_bytes());
        assert_eq!(decode(&writing), Ok(Observation::Writing));
    }
}
