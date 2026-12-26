//! Fixed first scheduler-config guard failure, diagnostic only. No syscall.
pub const SYMBOL: &str = "KAGIROI_SCHED_CONFIG_FAILURE_V1";
pub const BYTES: usize = 96;
pub const MAGIC: u64 = u64::from_le_bytes(*b"KSCF\x01\x00\x60\x00");
#[repr(u32)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Site {
    HiddenPublish = 1,
    VisibleOwnership = 2,
    TerminalFinish = 3,
    HiddenRollbackIdentity = 4,
    HiddenRollbackPhase = 5,
    HiddenRollbackRoot = 6,
    HiddenRollbackGeneration = 7,
    HiddenRollbackOwner = 8,
    BindCohort = 9,
    GenerationRollback = 10,
    GenerationRelease = 11,
    GroupRestore = 12,
    InitialRunRelease = 13,
    GroupArmIdentity = 14,
    ClosedPrefixRestore = 15,
}
impl Site {
    pub fn from_raw(n: u32) -> Option<Self> {
        Some(match n {
            1 => Self::HiddenPublish,
            2 => Self::VisibleOwnership,
            3 => Self::TerminalFinish,
            4 => Self::HiddenRollbackIdentity,
            5 => Self::HiddenRollbackPhase,
            6 => Self::HiddenRollbackRoot,
            7 => Self::HiddenRollbackGeneration,
            8 => Self::HiddenRollbackOwner,
            9 => Self::BindCohort,
            10 => Self::GenerationRollback,
            11 => Self::GenerationRelease,
            12 => Self::GroupRestore,
            13 => Self::InitialRunRelease,
            14 => Self::GroupArmIdentity,
            15 => Self::ClosedPrefixRestore,
            _ => return None,
        })
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Record {
    pub site: Site,
    pub pid: u32,
    pub index: u32,
    pub expected_phase: Option<u32>,
    pub actual: Option<(u32, u32, u64, u64)>,
    pub expected_root: Option<(u64, u64)>,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Observation {
    Empty,
    Writing,
    Complete(Record),
}
impl Record {
    pub fn words(self) -> [u64; 12] {
        let mut w = [0; 12];
        w[0] = 2;
        w[1] = MAGIC;
        w[2] = u64::from(self.site as u32) | (u64::from(self.pid) << 32);
        let flags = u32::from(self.actual.is_some())
            | (u32::from(self.expected_phase.is_some()) << 1)
            | (u32::from(self.expected_root.is_some()) << 2);
        w[3] = u64::from(self.index) | (u64::from(flags) << 32);
        w[4] = u64::from(self.expected_phase.unwrap_or(0));
        if let Some((phase, ops, root, generation)) = self.actual {
            w[4] |= u64::from(phase) << 32;
            w[5] = u64::from(ops);
            w[6] = root;
            w[7] = generation;
        }
        if let Some((root, generation)) = self.expected_root {
            w[8] = root;
            w[9] = generation;
        }
        w
    }
}
pub fn decode(b: &[u8]) -> Option<Observation> {
    if b.len() != BYTES {
        return None;
    }
    let mut w = [0u64; 12];
    for (n, c) in b.chunks_exact(8).enumerate() {
        w[n] = u64::from_le_bytes(c.try_into().ok()?);
    }
    match w[0] {
        0 => return w.iter().all(|x| *x == 0).then_some(Observation::Empty),
        1 => return Some(Observation::Writing),
        2 => {}
        _ => return None,
    }
    let flags = (w[3] >> 32) as u32;
    if w[1] != MAGIC
        || flags & !7 != 0
        || w[5] > u64::from(u32::MAX)
        || w[10] != 0
        || w[11] != 0
        || (flags & 1 == 0 && (w[4] >> 32 != 0 || w[5] != 0 || w[6] != 0 || w[7] != 0))
        || (flags & 2 == 0 && w[4] as u32 != 0)
        || (flags & 4 == 0 && (w[8] != 0 || w[9] != 0))
    {
        return None;
    }
    Some(Observation::Complete(Record {
        site: Site::from_raw(w[2] as u32)?,
        pid: (w[2] >> 32) as u32,
        index: w[3] as u32,
        expected_phase: (flags & 2 != 0).then_some(w[4] as u32),
        actual: (flags & 1 != 0).then_some(((w[4] >> 32) as u32, w[5] as u32, w[6], w[7])),
        expected_root: (flags & 4 != 0).then_some((w[8], w[9])),
    }))
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn complete_missing_empty_writing_and_invalid_are_distinct() {
        let r = Record {
            site: Site::HiddenPublish,
            pid: 1,
            index: 1,
            expected_phase: Some(2),
            actual: Some((0, 0, 0, 0)),
            expected_root: None,
        };
        let mut raw = [0; BYTES];
        for (i, w) in r.words().iter().enumerate() {
            raw[i * 8..i * 8 + 8].copy_from_slice(&w.to_le_bytes());
        }
        assert_eq!(decode(&raw), Some(Observation::Complete(r)));
        assert_eq!(decode(&[0; BYTES]), Some(Observation::Empty));
        let mut partial = [0; BYTES];
        partial[0] = 1;
        assert_eq!(decode(&partial), Some(Observation::Writing));
        for o in [8, 19, 31, 80, 95] {
            let mut bad = raw.clone();
            bad[o] ^= 128;
            assert!(decode(&bad).is_none());
        }
        assert!(decode(&raw[..BYTES - 1]).is_none());
    }
}
