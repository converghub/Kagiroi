//! Fixed, failure-only generic fork diagnostic. No syscall or resource authority.
pub const SYMBOL: &str = "KAGIROI_FORK_REJECTION_V1";
pub const BYTES: usize = 4096;
pub const HEADER_WORDS: usize = 8;
pub const RECORD_WORDS: usize = 24;
pub const RECORD_BYTES: usize = RECORD_WORDS * 8;
pub const CAPACITY: usize = 16;
pub const MAGIC: u64 = u64::from_le_bytes(*b"KFRJ1211");
pub const VERSION: u64 = 1;
pub const CLEANUP_COPY_RETURNED: u64 = 1;
pub const CLEANUP_ABORT_RETURNED: u64 = 2;
pub const CLEANUP_CALLER_GUARD_DROPPED: u64 = 4;

#[repr(u64)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Site {
    EndpointInheritance = 1,
    PageTables,
    BuildReservation,
    BuildTables,
    BuildIdentity,
    BootinfoParent,
    BootinfoAuthority,
    BootinfoRoot,
    BootinfoTranslation,
    BootinfoLength,
    BootinfoAllocation,
    BootinfoDigest,
    BootinfoSeal,
    PreparedRoot,
    ParentRecord,
    ParentClone,
    PageCount,
    MappingCount,
    ChildClone,
    BackingReserve,
    PageAllocationReserve,
    BlockAllocationReserve,
    MappingReserve,
    ExternalReserve,
    PageAddress,
    ParentAuthority,
    ParentDescriptor,
    RefaultAuthority,
    RefaultDescriptor,
    LowPageAbsent,
    ParentReceipt,
    ParentPhysical,
    ParentOwnership,
    ParentProvenance,
    ParentPermission,
    PageAllocation,
    ChildRecord,
    ExternalReplace,
    PrivateReplace,
    DuplicateBacking,
    BlockAuthority,
    BlockDescriptor,
    BlockAbsent,
    BlockPhysical,
    BlockProvenance,
    BlockAllocation,
    BlockRegister,
    RangeReserve,
    MappingBegin,
    MappingStagePage,
    MappingStageBlock,
    MappingApply,
    ExternalPrepare,
    MappingCommit,
    MappingHandoff,
    PublishIdentity,
    PublishPrepared,
    PublishOwners,
    PublishTables,
    PublishRuntime,
    PublishRegistration,
    PublishMapping,
    PublishAccess,
    PublishReservation,
    PublishStage,
    PublishAuxiliary,
    PublishSelector,
    PublishCohort,
    PublishCommit,
    ContextPid,
    ContextBuilding,
    ContextParentOperation,
    ContextChildOperation,
    ContextParentSave,
    ContextWriter,
    ContextExisting,
    ContextBinding,
    ContextRevalidate,
    ParentTid,
    ChildTid,
}
impl Site {
    pub fn from_raw(n: u64) -> Option<Self> {
        // Keep the closed wire vocabulary explicit; never transmute untrusted RAM.
        const ALL: &[Site] = &[
            Site::EndpointInheritance,
            Site::PageTables,
            Site::BuildReservation,
            Site::BuildTables,
            Site::BuildIdentity,
            Site::BootinfoParent,
            Site::BootinfoAuthority,
            Site::BootinfoRoot,
            Site::BootinfoTranslation,
            Site::BootinfoLength,
            Site::BootinfoAllocation,
            Site::BootinfoDigest,
            Site::BootinfoSeal,
            Site::PreparedRoot,
            Site::ParentRecord,
            Site::ParentClone,
            Site::PageCount,
            Site::MappingCount,
            Site::ChildClone,
            Site::BackingReserve,
            Site::PageAllocationReserve,
            Site::BlockAllocationReserve,
            Site::MappingReserve,
            Site::ExternalReserve,
            Site::PageAddress,
            Site::ParentAuthority,
            Site::ParentDescriptor,
            Site::RefaultAuthority,
            Site::RefaultDescriptor,
            Site::LowPageAbsent,
            Site::ParentReceipt,
            Site::ParentPhysical,
            Site::ParentOwnership,
            Site::ParentProvenance,
            Site::ParentPermission,
            Site::PageAllocation,
            Site::ChildRecord,
            Site::ExternalReplace,
            Site::PrivateReplace,
            Site::DuplicateBacking,
            Site::BlockAuthority,
            Site::BlockDescriptor,
            Site::BlockAbsent,
            Site::BlockPhysical,
            Site::BlockProvenance,
            Site::BlockAllocation,
            Site::BlockRegister,
            Site::RangeReserve,
            Site::MappingBegin,
            Site::MappingStagePage,
            Site::MappingStageBlock,
            Site::MappingApply,
            Site::ExternalPrepare,
            Site::MappingCommit,
            Site::MappingHandoff,
            Site::PublishIdentity,
            Site::PublishPrepared,
            Site::PublishOwners,
            Site::PublishTables,
            Site::PublishRuntime,
            Site::PublishRegistration,
            Site::PublishMapping,
            Site::PublishAccess,
            Site::PublishReservation,
            Site::PublishStage,
            Site::PublishAuxiliary,
            Site::PublishSelector,
            Site::PublishCohort,
            Site::PublishCommit,
            Site::ContextPid,
            Site::ContextBuilding,
            Site::ContextParentOperation,
            Site::ContextChildOperation,
            Site::ContextParentSave,
            Site::ContextWriter,
            Site::ContextExisting,
            Site::ContextBinding,
            Site::ContextRevalidate,
            Site::ParentTid,
            Site::ChildTid,
        ];
        ALL.iter().copied().find(|site| *site as u64 == n)
    }
}
#[repr(u64)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Domain {
    Errno = 1,
    Mapping,
    Proc,
    Predicate,
    SignedErrno,
    AllocationFailed,
    UnprojectedTyped,
    BootInfoSeal,
}
impl Domain {
    fn from_raw(n: u64) -> Option<Self> {
        Some(match n {
            1 => Self::Errno,
            2 => Self::Mapping,
            3 => Self::Proc,
            4 => Self::Predicate,
            5 => Self::SignedErrno,
            6 => Self::AllocationFailed,
            7 => Self::UnprojectedTyped,
            8 => Self::BootInfoSeal,
            _ => return None,
        })
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct Context {
    pub va: Option<u64>,
    /// Ordinal within the actual page/block/mapping loop, not a global count.
    pub ordinal: Option<u64>,
    pub requested: Option<(u64, u64)>,
    pub detail: Option<(u64, u64)>,
}
impl Context {
    pub const NONE: Self = Self {
        va: None,
        ordinal: None,
        requested: None,
        detail: None,
    };
    pub const fn page(va: u64, ordinal: u64) -> Self {
        Self {
            va: Some(va),
            ordinal: Some(ordinal),
            ..Self::NONE
        }
    }
    pub fn request(elements: usize, element_bytes: usize) -> Self {
        Self {
            requested: (elements as u64)
                .checked_mul(element_bytes as u64)
                .map(|bytes| (elements as u64, bytes)),
            ..Self::NONE
        }
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Cause {
    pub site: Site,
    pub domain: Domain,
    pub raw: i64,
    pub mapped: i64,
    pub context: Context,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Record {
    pub revision: u64,
    pub sequence: u64,
    pub caller: Option<u32>,
    pub owner: Option<u32>,
    pub child: Option<u32>,
    pub root: Option<(u64, u64)>,
    pub cause: Cause,
    pub returned: Option<i64>,
    pub maximum_pages: Option<u64>,
    /// 0: exact unpublished identity not observed, 1: identity observed, 2: published owner returned.
    pub publication: u64,
    pub cleanup: u64,
}
impl Record {
    pub fn words(self) -> [u64; RECORD_WORDS] {
        let mut w = [0; RECORD_WORDS];
        w[0] = self.revision;
        w[1] = self.sequence;
        for (i, value) in [(2, self.caller), (3, self.owner), (4, self.child)] {
            if let Some(value) = value {
                w[i] = u64::from(value);
                w[12] |= 1 << (i - 2);
            }
        }
        if let Some((root, generation)) = self.root {
            w[5] = root;
            w[6] = generation;
            w[12] |= 1 << 3;
        }
        w[7] = self.cause.site as u64;
        w[8] = self.cause.domain as u64;
        w[9] = self.cause.raw as u64;
        w[10] = self.cause.mapped as u64;
        if let Some(value) = self.returned {
            w[11] = value as u64;
            w[12] |= 1 << 4;
        }
        if let Some(value) = self.maximum_pages {
            w[13] = value;
            w[12] |= 1 << 5;
        }
        if let Some((count, bytes)) = self.cause.context.requested {
            w[14] = count;
            w[15] = bytes;
            w[12] |= 1 << 6;
        }
        if let Some(value) = self.cause.context.va {
            w[16] = value;
            w[12] |= 1 << 7;
        }
        if let Some(value) = self.cause.context.ordinal {
            w[17] = value;
            w[12] |= 1 << 8;
        }
        w[18] = self.publication;
        w[19] = self.cleanup;
        if let Some((a, b)) = self.cause.context.detail {
            w[20] = a;
            w[21] = b;
            w[12] |= 1 << 9;
        }
        w
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Observation {
    Empty,
    Writing,
    Complete(Record),
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Snapshot {
    pub claimed: usize,
    pub loss: u64,
    pub records: [Observation; CAPACITY],
}

pub fn decode(bytes: &[u8]) -> Result<Snapshot, &'static str> {
    if bytes.len() != BYTES {
        return Err("size");
    }
    let word = |n: usize| u64::from_le_bytes(bytes[n * 8..n * 8 + 8].try_into().unwrap());
    if word(0) != MAGIC
        || word(1) != VERSION
        || word(2) != CAPACITY as u64
        || word(3) != RECORD_BYTES as u64
        || word(4) > CAPACITY as u64
        || word(6) != 0
        || word(7) != 0
    {
        return Err("header");
    }
    if bytes[(HEADER_WORDS + CAPACITY * RECORD_WORDS) * 8..]
        .iter()
        .any(|b| *b != 0)
    {
        return Err("padding");
    }
    let claimed = word(4) as usize;
    let mut result = Snapshot {
        claimed,
        loss: word(5),
        records: [Observation::Empty; CAPACITY],
    };
    for index in 0..CAPACITY {
        let base = HEADER_WORDS + index * RECORD_WORDS;
        let w: [u64; RECORD_WORDS] = core::array::from_fn(|i| word(base + i));
        if index >= claimed {
            if w.iter().any(|v| *v != 0) {
                return Err("unclaimed_record");
            }
            continue;
        }
        if w[0] == 0 || w[0] & 1 != 0 {
            result.records[index] = Observation::Writing;
            continue;
        }
        let flag = |bit: u32| w[12] & (1 << bit) != 0;
        if w[0] < 2
            || w[1] != (index + 1) as u64
            || w[12] & !1023 != 0
            || w[18] > 2
            || w[19] & !7 != 0
            || w[22] != 0
            || w[23] != 0
        {
            return Err("record_shape");
        }
        for (bit, a, b) in [
            (0, 2, 2),
            (1, 3, 3),
            (2, 4, 4),
            (3, 5, 6),
            (4, 11, 11),
            (5, 13, 13),
            (6, 14, 15),
            (7, 16, 16),
            (8, 17, 17),
            (9, 20, 21),
        ] {
            if !flag(bit) && w[a..=b].iter().any(|value| *value != 0) {
                return Err("absent_field");
            }
        }
        let mut pids = [None; 3];
        for i in 0..3 {
            if flag(i as u32) {
                let pid = u32::try_from(w[i + 2]).map_err(|_| "pid")?;
                if !crate::proc::exact_pid_identity_is_valid_v1(pid) {
                    return Err("pid");
                }
                pids[i] = Some(pid);
            }
        }
        if flag(3) && (!flag(2) || w[5] == 0 || w[5] % 4096 != 0 || w[6] == 0) {
            return Err("root");
        }
        if w[10] == 0
            || w[10] > i32::MAX as u64
            || (flag(4) && (w[11] as i64 >= 0 || (w[11] as i64) < -(i32::MAX as i64)))
        {
            return Err("errno");
        }
        if (w[19] & CLEANUP_ABORT_RETURNED != 0
            && (w[18] != 2 || w[19] & CLEANUP_COPY_RETURNED == 0))
            || (flag(4) && w[19] & CLEANUP_COPY_RETURNED == 0)
        {
            return Err("cleanup");
        }
        let domain = Domain::from_raw(w[8]).ok_or("domain")?;
        if (domain == Domain::BootInfoSeal && !(1..=9).contains(&w[9]))
            || (domain == Domain::Errno && (w[9] == 0 || w[9] > i32::MAX as u64))
            || (domain == Domain::SignedErrno && (w[9] as i64 >= 0))
            || (domain == Domain::Mapping && !(1..=8).contains(&w[9]))
            || (domain == Domain::Proc && !(1..=14).contains(&w[9]))
            || (domain == Domain::Predicate && w[9] != 0)
            || ((domain == Domain::AllocationFailed || domain == Domain::UnprojectedTyped)
                && w[9] != 0)
        {
            return Err("raw_error");
        }
        result.records[index] = Observation::Complete(Record {
            revision: w[0],
            sequence: w[1],
            caller: pids[0],
            owner: pids[1],
            child: pids[2],
            root: flag(3).then_some((w[5], w[6])),
            cause: Cause {
                site: Site::from_raw(w[7]).ok_or("site")?,
                domain,
                raw: w[9] as i64,
                mapped: w[10] as i64,
                context: Context {
                    va: flag(7).then_some(w[16]),
                    ordinal: flag(8).then_some(w[17]),
                    requested: flag(6).then_some((w[14], w[15])),
                    detail: flag(9).then_some((w[20], w[21])),
                },
            },
            returned: flag(4).then_some(w[11] as i64),
            maximum_pages: flag(5).then_some(w[13]),
            publication: w[18],
            cleanup: w[19],
        });
    }
    Ok(result)
}
