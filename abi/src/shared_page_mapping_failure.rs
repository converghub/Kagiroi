//! First shared allocator-page mapping rejection. Scalars are observations,
//! never authority. Empty does not prove that a mapping was attempted.

pub const SYMBOL: &str = "KAGIROI_SHARED_PAGE_MAPPING_FAILURE_V1";
pub const BYTES: usize = 4096;
pub const RECORD_BYTES: usize = 192;
pub const RECORD_WORDS: usize = RECORD_BYTES / 8;
pub const MAGIC: u64 = u64::from_le_bytes(*b"KSHMAP01");

#[repr(u64)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Site {
    Input = 1,
    ByteLength = 2,
    Authority = 3,
    ProcRecord = 4,
    CloneRecord = 5,
    ReserveBackings = 6,
    ReserveJournal = 7,
    PrepareTransaction = 8,
    ReadDescriptor = 9,
    DisplacedReceipt = 10,
    SharedReceipt = 11,
    EncodeDescriptor = 12,
    StageLeaf = 13,
    Apply = 14,
    AdapterMemoryGate = 15,
    AdapterArguments = 16,
    AdapterFd = 17,
    AdapterBacking = 18,
    AdapterMapset = 19,
    AdapterAlias = 20,
    AdapterFixedRetirement = 21,
    AdapterReserveRange = 22,
    AdapterIdentityBuffer = 23,
    AdapterPageMissing = 24,
    AdapterPageIdentity = 25,
}
impl Site {
    fn decode(raw: u64) -> Option<Self> {
        Some(match raw {
            1 => Self::Input,
            2 => Self::ByteLength,
            3 => Self::Authority,
            4 => Self::ProcRecord,
            5 => Self::CloneRecord,
            6 => Self::ReserveBackings,
            7 => Self::ReserveJournal,
            8 => Self::PrepareTransaction,
            9 => Self::ReadDescriptor,
            10 => Self::DisplacedReceipt,
            11 => Self::SharedReceipt,
            12 => Self::EncodeDescriptor,
            13 => Self::StageLeaf,
            14 => Self::Apply,
            15 => Self::AdapterMemoryGate,
            16 => Self::AdapterArguments,
            17 => Self::AdapterFd,
            18 => Self::AdapterBacking,
            19 => Self::AdapterMapset,
            20 => Self::AdapterAlias,
            21 => Self::AdapterFixedRetirement,
            22 => Self::AdapterReserveRange,
            23 => Self::AdapterIdentityBuffer,
            24 => Self::AdapterPageMissing,
            25 => Self::AdapterPageIdentity,
            _ => return None,
        })
    }
}

/// The exact failing branch of authority capture, not a later snapshot.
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
}
impl AuthoritySite {
    fn decode(raw: u64) -> Option<Self> {
        Some(match raw {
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
            _ => return None,
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Identity {
    pub root: u64,
    pub root_generation: u64,
    pub incarnation: u64,
    pub address_revision: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Record {
    /// Requested full PID; an invalid requested PID is allowed only at Input
    /// or Authority/InvalidPid. It is not reconstructed as a live owner.
    pub pid: u32,
    pub address: u64,
    pub byte_len: u64,
    pub page_count: u64,
    pub permissions: u32,
    pub site: Site,
    /// Positive errno from the original mechanism, before caller projection.
    pub errno: i64,
    pub authority_site: Option<AuthoritySite>,
    pub page_ordinal: Option<u64>,
    /// Present only after obtaining the actual retained architecture owner.
    pub identity: Option<Identity>,
}

pub const fn initial_words() -> [u64; RECORD_WORDS] {
    let mut out = [0; RECORD_WORDS];
    out[1] = MAGIC;
    out[2] = 1 | ((RECORD_BYTES as u64) << 32);
    out[3] = 1; // first-only capacity
    out
}

impl Record {
    /// Encoding preserves even invalid scalar combinations. The consumer
    /// reports Invalid rather than silently dropping the first failure.
    pub fn words(self) -> [u64; RECORD_WORDS] {
        let mut out = initial_words();
        out[0] = 2;
        out[8] = u64::from(self.pid);
        out[9] = self.address;
        out[10] = self.byte_len;
        out[11] = self.page_count;
        out[12] = u64::from(self.permissions);
        out[13] = self.site as u64;
        out[14] = self.errno as u64;
        out[15] = self.authority_site.map_or(0, |site| site as u64);
        if let Some(ordinal) = self.page_ordinal {
            out[16] = 1;
            out[17] = ordinal;
        }
        if let Some(identity) = self.identity {
            out[18] = 1;
            out[19] = identity.root;
            out[20] = identity.root_generation;
            out[21] = identity.incarnation;
            out[22] = identity.address_revision;
        }
        out
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Observation {
    Empty,
    Writing,
    Complete {
        record: Record,
        loss: u64,
        ignored_after_first: u64,
        overflow: bool,
    },
}

pub fn decode(bytes: &[u8]) -> Result<Observation, &'static str> {
    if bytes.len() != BYTES {
        return Err("shared_mapping_failure_size");
    }
    let word =
        |index: usize| u64::from_le_bytes(bytes[index * 8..index * 8 + 8].try_into().unwrap());
    if word(1) != MAGIC
        || word(2) != (1 | ((RECORD_BYTES as u64) << 32))
        || word(3) != 1
        || word(6) > 1
        || word(7) != 0
        || word(23) != 0
        || bytes[RECORD_BYTES..].iter().any(|byte| *byte != 0)
    {
        return Err("shared_mapping_failure_header_or_reserved");
    }
    match word(0) {
        0 => {
            return ((4..RECORD_WORDS).all(|index| word(index) == 0))
                .then_some(Observation::Empty)
                .ok_or("shared_mapping_failure_unpublished_body");
        }
        1 => return Ok(Observation::Writing),
        2 => {}
        _ => return Err("shared_mapping_failure_publication"),
    }
    let site = Site::decode(word(13)).ok_or("shared_mapping_failure_site")?;
    let authority_site = match word(15) {
        0 => None,
        raw => Some(AuthoritySite::decode(raw).ok_or("shared_mapping_failure_authority_site")?),
    };
    if (site == Site::Authority) != authority_site.is_some()
        || word(8) > u32::MAX as u64
        || word(12) > u32::MAX as u64
        || !(1..=4095).contains(&word(14))
    {
        return Err("shared_mapping_failure_scalar_shape");
    }
    let page_ordinal = match (word(16), word(17)) {
        (0, 0) => None,
        (1, ordinal) if ordinal < word(11) => Some(ordinal),
        _ => return Err("shared_mapping_failure_ordinal"),
    };
    let identity = match word(18) {
        0 if (19..23).all(|index| word(index) == 0) => None,
        1 if word(19) != 0 && word(19) % 4096 == 0 && (20..23).all(|index| word(index) != 0) => {
            Some(Identity {
                root: word(19),
                root_generation: word(20),
                incarnation: word(21),
                address_revision: word(22),
            })
        }
        _ => return Err("shared_mapping_failure_identity"),
    };
    if (Site::ProcRecord as u64..=Site::Apply as u64).contains(&(site as u64)) != identity.is_some()
        || matches!(
            site,
            Site::ReadDescriptor
                | Site::DisplacedReceipt
                | Site::SharedReceipt
                | Site::EncodeDescriptor
                | Site::StageLeaf
                | Site::AdapterPageMissing
                | Site::AdapterPageIdentity
        ) != page_ordinal.is_some()
        || (site != Site::Input
            && !(site == Site::Authority && authority_site == Some(AuthoritySite::InvalidPid))
            && !crate::proc::exact_pid_identity_is_valid_v1(word(8) as u32))
    {
        return Err("shared_mapping_failure_presence");
    }
    if (Site::Authority as u64..=Site::Apply as u64).contains(&(site as u64)) {
        if word(11) == 0
            || word(11).checked_mul(4096) != Some(word(10))
            || word(9) % 4096 != 0
            || word(9).checked_add(word(10)).is_none()
        {
            return Err("shared_mapping_failure_geometry");
        }
    }
    Ok(Observation::Complete {
        record: Record {
            pid: word(8) as u32,
            address: word(9),
            byte_len: word(10),
            page_count: word(11),
            permissions: word(12) as u32,
            site,
            errno: word(14) as i64,
            authority_site,
            page_ordinal,
            identity,
        },
        loss: word(4),
        ignored_after_first: word(5),
        overflow: word(6) != 0,
    })
}
