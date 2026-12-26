//! First unresolved EL0 memory fault entering the existing Linux fatal branch.
//! This is an observation, never mutation authority or proof of exit completion.

pub const SYMBOL: &str = "KAGIROI_FATAL_PAGE_FAULT_FAILURE_V1";
pub const BYTES: usize = 4096;
pub const RECORD_BYTES: usize = 192;
pub const RECORD_WORDS: usize = RECORD_BYTES / 8;
pub const MAGIC: u64 = u64::from_le_bytes(*b"KPGFLT01");

#[repr(u64)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Site {
    InputRange = 1,
    ProcRecord = 2,
    Vma = 3,
    PermissionCeiling = 4,
    VmaProtection = 5,
    WriteProtection = 6,
    Authority = 7,
    ReadDescriptor = 8,
    BackingOwnership = 9,
    ReserveAllocationJournal = 10,
    UserPageAllocation = 11,
    CurrentRecord = 12,
    CurrentVma = 13,
    CurrentMetadata = 14,
    BackingReceipt = 15,
    PrepareRecord = 16,
    EncodeDescriptor = 17,
    PrepareTransaction = 18,
    StageLeaf = 19,
    Apply = 20,
    StageLeafJournal = 21,
    StageLeafAuthority = 22,
    StageLeafAddress = 23,
    StageLeafRootSeal = 24,
    StageLeafMutationRange = 25,
    StageLeafUpperTable = 26,
    StageLeafForeignDescriptor = 27,
    StageLeafRootIdentity = 28,
    StageLeafPoolPartition = 29,
    StageLeafPoolExhausted = 30,
    StageLeafSlotOwner = 31,
    StageLeafSlotGeneration = 32,
    StageLeafExecPublication = 33,
    StageLeafExecInvalid = 34,
    StageLeafExecPhysicalFence = 35,
    StageLeafExecRetiringRoot = 36,
    StageLeafExecStagingLimit = 37,
    StageLeafExecPublicationLimit = 38,
    StageLeafExecStagingStorage = 39,
    StageLeafExecPublicationStorage = 40,
    StageLeafExecNonceExhausted = 41,
}
impl Site {
    fn decode(raw: u64) -> Option<Self> {
        Some(match raw {
            1 => Self::InputRange,
            2 => Self::ProcRecord,
            3 => Self::Vma,
            4 => Self::PermissionCeiling,
            5 => Self::VmaProtection,
            6 => Self::WriteProtection,
            7 => Self::Authority,
            8 => Self::ReadDescriptor,
            9 => Self::BackingOwnership,
            10 => Self::ReserveAllocationJournal,
            11 => Self::UserPageAllocation,
            12 => Self::CurrentRecord,
            13 => Self::CurrentVma,
            14 => Self::CurrentMetadata,
            15 => Self::BackingReceipt,
            16 => Self::PrepareRecord,
            17 => Self::EncodeDescriptor,
            18 => Self::PrepareTransaction,
            19 => Self::StageLeaf,
            20 => Self::Apply,
            21 => Self::StageLeafJournal,
            22 => Self::StageLeafAuthority,
            23 => Self::StageLeafAddress,
            24 => Self::StageLeafRootSeal,
            25 => Self::StageLeafMutationRange,
            26 => Self::StageLeafUpperTable,
            27 => Self::StageLeafForeignDescriptor,
            28 => Self::StageLeafRootIdentity,
            29 => Self::StageLeafPoolPartition,
            30 => Self::StageLeafPoolExhausted,
            31 => Self::StageLeafSlotOwner,
            32 => Self::StageLeafSlotGeneration,
            33 => Self::StageLeafExecPublication,
            34 => Self::StageLeafExecInvalid,
            35 => Self::StageLeafExecPhysicalFence,
            36 => Self::StageLeafExecRetiringRoot,
            37 => Self::StageLeafExecStagingLimit,
            38 => Self::StageLeafExecPublicationLimit,
            39 => Self::StageLeafExecStagingStorage,
            40 => Self::StageLeafExecPublicationStorage,
            41 => Self::StageLeafExecNonceExhausted,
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
    UserAccessCoreSlotBusy = 13,
    UserAccessGateClosed = 14,
    UserAccessStaleGateGeneration = 15,
    UserAccessAdmissionUnavailable = 16,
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
            11 => Self::UserAccessReadersActive,
            12 => Self::UserAccessBusy,
            13 => Self::UserAccessCoreSlotBusy,
            14 => Self::UserAccessGateClosed,
            15 => Self::UserAccessStaleGateGeneration,
            16 => Self::UserAccessAdmissionUnavailable,
            _ => return None,
        })
    }
}

#[repr(u64)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AllocatorError {
    InvalidAlignment = 1,
    InvalidRange = 2,
    UnknownAllocation = 3,
    DomainMismatch = 4,
    GenerationMismatch = 5,
    AlreadyReturned = 6,
    ReturnAlreadyReserved = 7,
    ConflictingAdoption = 8,
    DuplicateBatchEntry = 9,
    CrossPoolOverlap = 10,
    CapacityExhausted = 11,
    GenerationExhausted = 12,
    RecordStorageExhausted = 13,
    ReturnCreditStorageExhausted = 14,
    PhysicalExtentExhausted = 15,
}
impl AllocatorError {
    fn decode(raw: u64) -> Option<Self> {
        Some(match raw {
            1 => Self::InvalidAlignment,
            2 => Self::InvalidRange,
            3 => Self::UnknownAllocation,
            4 => Self::DomainMismatch,
            5 => Self::GenerationMismatch,
            6 => Self::AlreadyReturned,
            7 => Self::ReturnAlreadyReserved,
            8 => Self::ConflictingAdoption,
            9 => Self::DuplicateBatchEntry,
            10 => Self::CrossPoolOverlap,
            11 => Self::CapacityExhausted,
            12 => Self::GenerationExhausted,
            13 => Self::RecordStorageExhausted,
            14 => Self::ReturnCreditStorageExhausted,
            15 => Self::PhysicalExtentExhausted,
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
    pub pid: u32,
    pub address: u64,
    pub code: u32,
    pub site: Site,
    /// None for original bool-only validation branches. No invented errno.
    pub errno: Option<i64>,
    pub authority_site: Option<AuthoritySite>,
    pub allocator_error: Option<AllocatorError>,
    /// Only populated after the actual retained authority passed its range check.
    pub identity: Option<Identity>,
    pub elr: u64,
    pub esr: u64,
    /// Actual register observation, distinct from retained owner identity.
    pub ttbr0_root: u64,
    pub spsr: u64,
}

pub const fn initial_words() -> [u64; RECORD_WORDS] {
    let mut out = [0; RECORD_WORDS];
    out[1] = MAGIC;
    out[2] = 1 | ((RECORD_BYTES as u64) << 32);
    out[3] = 1;
    out
}
impl Record {
    pub fn words(self) -> [u64; RECORD_WORDS] {
        let mut out = initial_words();
        out[0] = 2;
        out[8] = self.pid as u64;
        out[9] = self.address;
        out[10] = self.code as u64;
        out[11] = self.site as u64;
        out[12] = self.errno.unwrap_or(0) as u64;
        out[13] = self.authority_site.map_or(0, |value| value as u64);
        out[14] = self.allocator_error.map_or(0, |value| value as u64);
        if let Some(identity) = self.identity {
            out[15] = 1;
            out[16] = identity.root;
            out[17] = identity.root_generation;
            out[18] = identity.incarnation;
            out[19] = identity.address_revision;
        }
        out[20] = self.elr;
        out[21] = self.esr;
        out[22] = self.ttbr0_root;
        out[23] = self.spsr;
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
        return Err("fatal_fault_size");
    }
    let word = |i: usize| u64::from_le_bytes(bytes[i * 8..i * 8 + 8].try_into().unwrap());
    if word(1) != MAGIC
        || word(2) != (1 | ((RECORD_BYTES as u64) << 32))
        || word(3) != 1
        || word(6) > 1
        || word(7) != 0
        || bytes[RECORD_BYTES..].iter().any(|byte| *byte != 0)
    {
        return Err("fatal_fault_header_or_reserved");
    }
    match word(0) {
        0 => {
            return ((4..RECORD_WORDS).all(|i| word(i) == 0))
                .then_some(Observation::Empty)
                .ok_or("fatal_fault_unpublished_body");
        }
        1 => return Ok(Observation::Writing),
        2 => {}
        _ => return Err("fatal_fault_publication"),
    }
    let site = Site::decode(word(11)).ok_or("fatal_fault_site")?;
    let authority_site = match word(13) {
        0 => None,
        raw => Some(AuthoritySite::decode(raw).ok_or("fatal_fault_authority_site")?),
    };
    let allocator_error = match word(14) {
        0 => None,
        raw => Some(AllocatorError::decode(raw).ok_or("fatal_fault_allocator_error")?),
    };
    let errno = match word(12) {
        0 => None,
        raw @ 1..=4095 => Some(raw as i64),
        _ => return Err("fatal_fault_errno"),
    };
    let identity = match word(15) {
        0 if (16..20).all(|i| word(i) == 0) => None,
        1 if word(16) != 0 && word(16) % 4096 == 0 && (17..20).all(|i| word(i) != 0) => {
            Some(Identity {
                root: word(16),
                root_generation: word(17),
                incarnation: word(18),
                address_revision: word(19),
            })
        }
        _ => return Err("fatal_fault_identity"),
    };
    if word(8) == 0
        || word(8) > u32::MAX as u64
        || !crate::proc::exact_pid_identity_is_valid_v1(word(8) as u32)
        || word(10) > u32::MAX as u64
        || (site == Site::Authority) != authority_site.is_some()
        || (site == Site::UserPageAllocation) != allocator_error.is_some()
        || (site as u64 >= Site::ReadDescriptor as u64) != identity.is_some()
        || (site as u64 >= Site::Authority as u64 || site == Site::PermissionCeiling)
            != errno.is_some()
        || !matches!((word(21) >> 26) & 0x3f, 0x20 | 0x21 | 0x24 | 0x25)
        || word(22) == 0
        || word(22) % 4096 != 0
        || word(23) & 15 != 0
    {
        return Err("fatal_fault_scalar_or_site_shape");
    }
    Ok(Observation::Complete {
        record: Record {
            pid: word(8) as u32,
            address: word(9),
            code: word(10) as u32,
            site,
            errno,
            authority_site,
            allocator_error,
            identity,
            elr: word(20),
            esr: word(21),
            ttbr0_root: word(22),
            spsr: word(23),
        },
        loss: word(4),
        ignored_after_first: word(5),
        overflow: word(6) != 0,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    pub fn bytes(words: [u64; RECORD_WORDS]) -> [u8; BYTES] {
        let mut out = [0; BYTES];
        for (i, w) in words.iter().enumerate() {
            out[i * 8..i * 8 + 8].copy_from_slice(&w.to_le_bytes());
        }
        out
    }
    fn record() -> Record {
        Record {
            pid: 4103,
            address: 0x359242b80,
            code: 6,
            site: Site::Authority,
            errno: Some(16),
            authority_site: Some(AuthoritySite::UserAccessReadersActive),
            allocator_error: None,
            identity: None,
            elr: 0x333ca2a00,
            esr: 0x92000046,
            ttbr0_root: 0x60000000,
            spsr: 0,
        }
    }
    #[test]
    fn fatal_fault_codec_keeps_actual_error_and_independent_register_identity() {
        assert_eq!(decode(&bytes(initial_words())), Ok(Observation::Empty));
        let rec = record();
        assert_eq!(
            decode(&bytes(rec.words())),
            Ok(Observation::Complete {
                record: rec,
                loss: 0,
                ignored_after_first: 0,
                overflow: false
            })
        );
        let mut writing = initial_words();
        writing[0] = 1;
        assert_eq!(decode(&bytes(writing)), Ok(Observation::Writing));
        for site in [
            AuthoritySite::UserAccessCoreSlotBusy,
            AuthoritySite::UserAccessGateClosed,
            AuthoritySite::UserAccessStaleGateGeneration,
            AuthoritySite::UserAccessAdmissionUnavailable,
        ] {
            let detailed = Record {
                authority_site: Some(site),
                ..rec
            };
            assert!(matches!(decode(&bytes(detailed.words())),
                Ok(Observation::Complete { record, .. }) if record == detailed));
        }
    }
}
