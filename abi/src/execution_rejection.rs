//! Finite observations at caller-visible failure conversion points. A row is
//! not a retry permit, execution authority, or a complete failure history.
//! Only non-terminal conversions live here: a stop records into the unified
//! stop record (`crate::stop_record`), never into these rows.

pub const MAGIC: u64 = u64::from_le_bytes(*b"KXRE11SR");
pub const VERSION: u64 = 11;
pub const ROWS: usize = 5;
pub const ROW_WORDS: usize = 16;
pub const HEADER_WORDS: usize = 4;
pub const BYTES: usize = (HEADER_WORDS + ROWS * ROW_WORDS) * 8;

/// Codes of sites that went away stay retired: a saved record names its site
/// by the code alone.
#[repr(u64)]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Site {
    PollInitialRead = 5,
    PollInitialWrite = 6,
    FutexInitialRead = 7,
    CloneParentTidCopyOut = 11,
    CloneChildTidCopyOut = 12,
    /// Direct syscall copy outside every state/resource lock; detail1 (word
    /// 13) carries the Linux syscall number.
    UnlockedSyscallCopyIn = 15,
    UnlockedSyscallCopyOut = 29,
    WaitsetRegistration = 32,
    WaitsetCompletion = 33,
    CloneAdmission = 35,
    ReleaseAdmission = 36,
    PathCopyIn = 45,
    /// Independent first EBUSY. Never replaces CloneAdmission's EAGAIN.
    CloneBusy = 46,
}

impl Site {
    pub const fn row(self) -> usize {
        match self {
            Self::WaitsetRegistration | Self::WaitsetCompletion => 1,
            Self::CloneAdmission => 2,
            Self::ReleaseAdmission => 3,
            Self::CloneBusy => 4,
            _ => 0,
        }
    }

    fn reason_valid(self, code: u64) -> bool {
        let last = match self {
            Self::WaitsetRegistration => 9,
            Self::WaitsetCompletion => 2,
            Self::CloneAdmission => 6,
            Self::CloneBusy => 11,
            Self::ReleaseAdmission => 5,
            _ => 12,
        };
        (1..=last).contains(&code)
    }

    pub const fn from_code(code: u64) -> Option<Self> {
        Some(match code {
            5 => Self::PollInitialRead,
            6 => Self::PollInitialWrite,
            7 => Self::FutexInitialRead,
            11 => Self::CloneParentTidCopyOut,
            12 => Self::CloneChildTidCopyOut,
            15 => Self::UnlockedSyscallCopyIn,
            29 => Self::UnlockedSyscallCopyOut,
            32 => Self::WaitsetRegistration,
            33 => Self::WaitsetCompletion,
            35 => Self::CloneAdmission,
            36 => Self::ReleaseAdmission,
            45 => Self::PathCopyIn,
            46 => Self::CloneBusy,
            _ => return None,
        })
    }
}

/// Words 5..14 are optional; a presence bit distinguishes an observed zero
/// scalar from missing data. Identity words 5..11 must be nonzero if present.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Record {
    words: [u64; ROW_WORDS],
}

impl Record {
    pub const fn new(site: Site, reason: u64, core: usize) -> Self {
        let mut words = [0; ROW_WORDS];
        words[0] = 2;
        words[1] = site as u64;
        words[2] = reason;
        words[4] = core as u64;
        Self { words }
    }

    pub fn identity(mut self, pid: u32, root: u64, incarnation: u64, revision: u64) -> Self {
        for (index, value) in [u64::from(pid), root, incarnation, revision]
            .into_iter()
            .enumerate()
        {
            if value != 0 {
                self = self.value(index + 5, value);
            }
        }
        self
    }

    pub fn value(mut self, word: usize, value: u64) -> Self {
        assert!((5..=14).contains(&word));
        self.words[3] |= 1 << (word - 5);
        self.words[word] = value;
        self
    }

    pub const fn words(self) -> [u64; ROW_WORDS] {
        self.words
    }

    pub fn row(self) -> Option<usize> {
        Site::from_code(self.words[1]).map(Site::row)
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Error {
    Shape,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Row {
    Empty,
    Writing,
    Complete(Record),
}

pub fn decode(bytes: &[u8]) -> Result<[Row; ROWS], Error> {
    if bytes.len() != BYTES {
        return Err(Error::Shape);
    }
    let mut words = [0u64; BYTES / 8];
    for (word, chunk) in words.iter_mut().zip(bytes.chunks_exact(8)) {
        *word = u64::from_le_bytes(chunk.try_into().map_err(|_| Error::Shape)?);
    }
    if words[..HEADER_WORDS] != [MAGIC, VERSION, BYTES as u64, 0] {
        return Err(Error::Shape);
    }
    let mut rows = [Row::Empty; ROWS];
    for (index, row) in words[HEADER_WORDS..].chunks_exact(ROW_WORDS).enumerate() {
        rows[index] = match row[0] {
            0 if row.iter().all(|word| *word == 0) => Row::Empty,
            1 => Row::Writing,
            2 => {
                let site = Site::from_code(row[1]).ok_or(Error::Shape)?;
                if site.row() != index
                    || !site.reason_valid(row[2])
                    || row[3] & !0x3ff != 0
                    || row[15] != 0
                    || row[5] > u64::from(u32::MAX)
                    || (site == Site::PathCopyIn && row[14] != (-crate::errno::EFAULT) as u64)
                {
                    return Err(Error::Shape);
                }
                if site == Site::CloneBusy
                    && (row[3] != 0x381
                        || row[14] != (-crate::errno::EBUSY) as u64
                        || row[12] > u64::from(u32::MAX)
                        || row[12] == row[5]
                        || (row[2] <= 2) != (row[12] == 0)
                        || !match row[2] {
                            2 => matches!(row[13], 1..=9 | 0x100 | 0x101),
                            3 => matches!(row[13], 1..=9),
                            5 => row[13] <= 2,
                            6 => u16::try_from(row[13]).is_ok_and(
                                crate::execution_lifecycle::linux_reject_reason_is_allowed_v1,
                            ),
                            8 => matches!(row[13], 1..=4),
                            _ => row[13] == 0,
                        })
                {
                    return Err(Error::Shape);
                }
                for word in 5..=14 {
                    let present = row[3] & (1 << (word - 5)) != 0;
                    let identity = word <= 11;
                    if (!present && row[word] != 0) || (present && identity && row[word] == 0) {
                        return Err(Error::Shape);
                    }
                }
                Row::Complete(Record {
                    words: row.try_into().map_err(|_| Error::Shape)?,
                })
            }
            _ => return Err(Error::Shape),
        };
    }
    Ok(rows)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bytes() -> [u8; BYTES] {
        let mut b = [0; BYTES];
        for (i, w) in [MAGIC, VERSION, BYTES as u64, 0].into_iter().enumerate() {
            b[i * 8..i * 8 + 8].copy_from_slice(&w.to_le_bytes());
        }
        b
    }

    fn put(b: &mut [u8; BYTES], row: usize, record: Record) {
        for (i, word) in record.words().into_iter().enumerate() {
            let offset = (HEADER_WORDS + row * ROW_WORDS + i) * 8;
            b[offset..offset + 8].copy_from_slice(&word.to_le_bytes());
        }
    }

    #[test]
    fn independent_rows_and_presence_never_invent_identity_or_complete_writing() {
        let mut b = bytes();
        assert_eq!(decode(&b), Ok([Row::Empty; ROWS]));
        let record = Record::new(Site::WaitsetRegistration, 3, 2)
            .identity(4106, 0, 0, 0)
            .value(12, 0);
        put(&mut b, 1, record);
        assert_eq!(
            decode(&b),
            Ok([
                Row::Empty,
                Row::Complete(record),
                Row::Empty,
                Row::Empty,
                Row::Empty
            ])
        );
        b[HEADER_WORDS * 8] = 1;
        assert_eq!(decode(&b).unwrap()[0], Row::Writing);
        for (word, value) in [
            (1, Site::PathCopyIn as u64),
            (2, 0),
            (2, 99),
            (3, 1 << 10),
            (6, 1),
            (15, 1),
        ] {
            let mut bad = b;
            let p = (HEADER_WORDS + ROW_WORDS + word) * 8;
            bad[p..p + 8].copy_from_slice(&value.to_le_bytes());
            assert_eq!(decode(&bad), Err(Error::Shape), "{word}");
        }
        let mut zero_identity = b;
        let p = (HEADER_WORDS + ROW_WORDS + 3) * 8;
        let mask = u64::from_le_bytes(zero_identity[p..p + 8].try_into().unwrap()) | 1 << 1;
        zero_identity[p..p + 8].copy_from_slice(&mask.to_le_bytes());
        assert_eq!(decode(&zero_identity), Err(Error::Shape));
        b[8] = 0;
        assert_eq!(decode(&b), Err(Error::Shape));
    }
}
