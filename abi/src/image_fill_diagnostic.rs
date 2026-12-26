//! Bounded diagnostic of real unpublished AArch image storage. No field is an
//! authority, resident-PID claim, performance sample, or release proof.

pub const SYMBOL: &str = "KAGIROI_IMAGE_FILL_DIAGNOSTIC_V1";
pub const MAGIC: u64 = u64::from_le_bytes(*b"IFILL145");
// All versions have the same wire geometry. Each counts the
// structural pages its kernel actually allocates and retires.
pub const VERSION: u64 = if cfg!(feature = "aarch64-wide-private-mmap") {
    9
} else {
    4
};
pub const STRUCTURAL_TABLES: usize = crate::aarch64_private_memory::STRUCTURAL_PAGES;

pub const fn structural_tables(version: u64) -> Option<usize> {
    match version {
        1 => Some(8),
        2 => Some(9),
        3 => Some(13),
        4 => Some(8 + crate::aarch64_private_memory::STANDARD_PRIVATE_SLOTS),
        5 => Some(8 + 52),
        6 => Some(8 + 68),
        7 => Some(8 + 80),
        8 => Some(8 + 97),
        9 => Some(8 + crate::aarch64_private_memory::WIDE_PRIVATE_SLOTS),
        _ => None,
    }
}
pub const HEADER_BYTES: usize = 512;
pub const CASE_BYTES: usize = 256;
pub const CASE_COUNT: usize = 7;
pub const BINDING_OFFSET: usize = HEADER_BYTES + CASE_BYTES * CASE_COUNT;
pub const BINDING_BYTES: usize = 512;
pub const ALLOCATIONS_OFFSET: usize = 4096;
pub const ALLOCATION_BYTES: usize = 64;
pub const ALLOCATION_CAPACITY: usize = 1024;
pub const BYTES: usize = ALLOCATIONS_OFFSET + ALLOCATION_BYTES * ALLOCATION_CAPACITY;
pub const WORDS: usize = BYTES / 8;
pub const REVISION: usize = 8;
pub const PHASE: usize = 9;
pub const LOSS: usize = 10;
pub const INVALID: usize = 11;
pub const OVERFLOW: usize = 12;
pub const BOOT_CASES: usize = 13;
pub const FIRST_FAILURE: usize = 14;
/// The seven boot cases ran, but there is no longer a delivery-bound request
/// to join to the abort observer. This is a terminal incomplete diagnostic.
pub const REQUEST_TRANSPORT_RETIRED: u64 = 101;
pub const SHAPE_PID_ONLY: usize = 15;
pub const BOOT_CORE: usize = 16;
pub const BOOT_PID: usize = 17;
pub const BOOT_ROOT: usize = 18;
pub const BOOT_GENERATION: usize = 19;
pub const BOOT_TABLES: usize = 20;
pub const BOOT_TABLES_RETURNED: usize = 21;
pub const REQUEST_PAGES: usize = 22;
pub const REQUEST_PAGES_RETURNED: usize = 23;
pub const PREFIX_WRITES: usize = 24;
pub const PREFIX_BYTES: usize = 25;
pub const WRITE_ERRNO: usize = 26;
pub const ABORT_CALL_ERRNO: usize = 27;
pub const ABORT_RESULT_ERRNO: usize = 28;
pub const ABORT_CALLS: usize = 29;
pub const ABORT_COMPLETED: usize = 30;
pub const ALLOCATIONS: usize = 31;
pub const STAGE_DISCARDED: usize = 32;
pub const REQUEST_TABLES: usize = 33;
pub const REQUEST_TABLES_RETURNED: usize = 34;
pub const UNCERTAIN: usize = 35;
pub const BOOT_RUNNING: u64 = 1;
pub const BOOT_PASSED: u64 = 2;
pub const PREFIX_WRITTEN: u64 = 3;
pub const WRITE_REJECTED: u64 = 4;
pub const STORAGE_DISCARDED: u64 = 5;
pub const ABORT_FINISHED: u64 = 6;
pub const BOOT_TABLE: u64 = 1;
pub const REQUEST_PAGE: u64 = 2;
pub const REQUEST_TABLE: u64 = 3;

pub const fn initial_words() -> [u64; WORDS] {
    let mut words = [0; WORDS];
    words[0] = MAGIC;
    words[1] = VERSION;
    words[2] = BYTES as u64;
    words[3] = HEADER_BYTES as u64;
    words[4] = CASE_BYTES as u64;
    words[5] = CASE_COUNT as u64;
    words[6] = ALLOCATIONS_OFFSET as u64;
    words[7] = ALLOCATION_CAPACITY as u64;
    words
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    Length,
    Header,
    Unstable,
    Reserved,
    Shape,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Allocation {
    pub id: u64,
    pub generation: u64,
    pub domain: u64,
    pub class: u64,
    pub physical: u64,
    pub bytes: u64,
}

impl Allocation {
    fn valid(self) -> bool {
        self.id != 0
            && self.generation != 0
            && self.domain == 1
            && (1..=2).contains(&self.class)
            && self.physical != 0
            && self.physical % 4096 == 0
            && self.bytes == 4096
            && self.physical.checked_add(self.bytes).is_some()
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Report<'a> {
    bytes: &'a [u8],
}

impl Report<'_> {
    pub fn word(self, word: usize) -> u64 {
        u64::from_le_bytes(self.bytes[word * 8..word * 8 + 8].try_into().unwrap())
    }

    pub fn case_word(self, case: usize, word: usize) -> u64 {
        self.word(HEADER_BYTES / 8 + case * CASE_BYTES / 8 + word)
    }

    pub fn binding_word(self, word: usize) -> u64 {
        self.word(BINDING_OFFSET / 8 + word)
    }

    pub fn allocation(self, word: usize) -> Allocation {
        Allocation {
            id: self.word(word),
            generation: self.word(word + 1),
            domain: self.word(word + 2),
            class: self.word(word + 3),
            physical: self.word(word + 4),
            bytes: self.word(word + 5),
        }
    }

    pub fn case_passed(self, case: usize) -> bool {
        self.case_word(case, 0) == 1
            && self.case_word(case, 2) == self.case_word(case, 3)
            && self.case_word(case, 5) == 1
            && self.case_word(case, 6) == self.case_word(case, 7)
            && (case != 0 || self.case_word(case, 10) == 1)
            && (case != 1 || self.case_word(case, 8) == 1)
    }

    fn returned_rows_match(self) -> bool {
        let mut counts = [0; 3];
        let mut returned = [0; 3];
        let mut boot_root = false;
        let mut request_root = false;
        for slot in 0..self.word(ALLOCATIONS) as usize {
            let start = ALLOCATIONS_OFFSET / 8 + slot * 8;
            let kind = self.word(start);
            let id = self.allocation(start + 1);
            counts[kind as usize - 1] += 1;
            returned[kind as usize - 1] += self.word(start + 7);
            boot_root |= kind == BOOT_TABLE
                && id.physical == self.word(BOOT_ROOT)
                && id.generation == self.word(BOOT_GENERATION);
            request_root |= kind == REQUEST_TABLE
                && id.physical == self.binding_word(17)
                && id.generation == self.binding_word(18);
        }
        boot_root
            && request_root
            && counts
                == [
                    self.word(BOOT_TABLES),
                    self.word(REQUEST_PAGES),
                    self.word(REQUEST_TABLES),
                ]
            && returned
                == [
                    self.word(BOOT_TABLES_RETURNED),
                    self.word(REQUEST_PAGES_RETURNED),
                    self.word(REQUEST_TABLES_RETURNED),
                ]
    }

    pub fn complete(self) -> bool {
        let Some(tables) = structural_tables(self.word(1)).map(|count| count as u64) else {
            return false;
        };
        let fresh = self.allocation(HEADER_BYTES / 8 + 9);
        let recycled = self.allocation(HEADER_BYTES / 8 + CASE_BYTES / 8 + 9);
        self.word(PHASE) == ABORT_FINISHED
            && self.binding_word(0) == 1
            && self.binding_word(25) == 1
            && self.returned_rows_match()
            && fresh.id == recycled.id
            && fresh.physical == recycled.physical
            && fresh.domain == recycled.domain
            && fresh.class == recycled.class
            && fresh.bytes == recycled.bytes
            && recycled.generation > fresh.generation
            && [LOSS, INVALID, OVERFLOW, FIRST_FAILURE, UNCERTAIN]
                .into_iter()
                .all(|word| self.word(word) == 0)
            && self.word(BOOT_CASES) == CASE_COUNT as u64
            && (0..CASE_COUNT).all(|case| self.case_passed(case))
            && self.word(BOOT_TABLES) == tables
            && self.word(BOOT_TABLES_RETURNED) == tables
            && self.word(PREFIX_WRITES) == 1
            && self.word(PREFIX_BYTES) != 0
            && self.word(WRITE_ERRNO) == crate::errno::EIO as u64
            && self.word(ABORT_CALLS) == 1
            && self.word(ABORT_CALL_ERRNO) == crate::errno::EIO as u64
            && self.word(ABORT_RESULT_ERRNO) == crate::errno::EIO as u64
            && self.word(ABORT_COMPLETED) == 1
            && self.word(STAGE_DISCARDED) == 1
            && self.word(REQUEST_PAGES) != 0
            && self.word(REQUEST_PAGES) == self.word(REQUEST_PAGES_RETURNED)
            && self.word(REQUEST_TABLES) == tables
            && self.word(REQUEST_TABLES_RETURNED) == tables
    }
}

pub fn decode(bytes: &[u8]) -> Result<Report<'_>, Error> {
    if bytes.len() != BYTES {
        return Err(Error::Length);
    }
    let r = Report { bytes };
    let initial = initial_words();
    if structural_tables(r.word(1)).is_none()
        || (0..8).any(|word| word != 1 && r.word(word) != initial[word])
    {
        return Err(Error::Header);
    }
    if r.word(REVISION) & 1 != 0 {
        return Err(Error::Unstable);
    }
    if r.word(PHASE) > ABORT_FINISHED
        || r.word(BOOT_CASES) > CASE_COUNT as u64
        || r.word(ALLOCATIONS) > ALLOCATION_CAPACITY as u64
        || r.word(SHAPE_PID_ONLY) > 1
        || r.word(BOOT_CORE) != 0
    {
        return Err(Error::Shape);
    }
    if (36..HEADER_BYTES / 8).any(|word| r.word(word) != 0)
        || (BINDING_OFFSET / 8 + 26..ALLOCATIONS_OFFSET / 8).any(|word| r.word(word) != 0)
    {
        return Err(Error::Reserved);
    }
    if r.word(PHASE) != 0
        && (r.word(SHAPE_PID_ONLY) != 1
            || !crate::proc::exact_pid_identity_is_valid_v1(r.word(BOOT_PID) as u32)
            || r.word(BOOT_PID) > u32::MAX as u64
            || r.word(BOOT_ROOT) == 0
            || r.word(BOOT_ROOT) % 4096 != 0
            || r.word(BOOT_GENERATION) == 0)
    {
        return Err(Error::Shape);
    }
    for case in 0..CASE_COUNT {
        let start = HEADER_BYTES / 8 + case * CASE_BYTES / 8;
        if case >= r.word(BOOT_CASES) as usize {
            if (0..CASE_BYTES / 8).any(|word| r.word(start + word) != 0) {
                return Err(Error::Reserved);
            }
            continue;
        }
        let expected = [0, 0, 16, 16, 22, 16, 0][case];
        if r.case_word(case, 0) != 1
            || r.case_word(case, 1) != case as u64 + 1
            || r.case_word(case, 2) != expected
            || r.case_word(case, 3) > 4095
            || r.case_word(case, 5) > 1
            || !(1..=2).contains(&r.case_word(case, 6))
            || r.case_word(case, 7) > r.case_word(case, 6)
            || r.case_word(case, 8) > 1
            || !(1..=2).contains(&(r.case_word(case, 4) / 4096))
            || r.case_word(case, 4) % 4096 != 0
        {
            return Err(Error::Shape);
        }
        for allocation in 0..r.case_word(case, 6) as usize {
            let id = r.allocation(start + 9 + allocation * 6);
            if !id.valid() || id.class != 1 {
                return Err(Error::Shape);
            }
        }
        if (9 + r.case_word(case, 6) as usize * 6..CASE_BYTES / 8)
            .any(|word| r.word(start + word) != 0)
        {
            return Err(Error::Reserved);
        }
    }
    if r.binding_word(0) > 1 || r.binding_word(25) > 1 {
        return Err(Error::Shape);
    }
    if r.binding_word(0) == 0 {
        if (1..26).any(|word| r.binding_word(word) != 0) {
            return Err(Error::Reserved);
        }
    } else if ![1, 2].into_iter().all(|word| {
        r.binding_word(word) <= u32::MAX as u64
            && crate::proc::exact_pid_identity_is_valid_v1(r.binding_word(word) as u32)
    }) || [3, 4, 5, 14, 15, 16, 17, 18, 19, 20, 24]
        .into_iter()
        .any(|word| r.binding_word(word) == 0)
        || r.binding_word(14) % 4096 != 0
        || r.binding_word(17) % 4096 != 0
        || r.binding_word(16) != r.binding_word(1)
        || r.binding_word(19) != r.binding_word(1)
        || (6..10).all(|word| r.binding_word(word) == 0)
        || (10..14).all(|word| r.binding_word(word) == 0)
        || (r.word(PHASE) >= WRITE_REJECTED && r.binding_word(22) == 0)
    {
        return Err(Error::Shape);
    }
    for slot in 0..ALLOCATION_CAPACITY {
        let start = ALLOCATIONS_OFFSET / 8 + slot * ALLOCATION_BYTES / 8;
        if slot >= r.word(ALLOCATIONS) as usize {
            if (0..8).any(|word| r.word(start + word) != 0) {
                return Err(Error::Reserved);
            }
        } else if !(1..=3).contains(&r.word(start))
            || !r.allocation(start + 1).valid()
            || r.word(start + 7) > 1
            || r.allocation(start + 1).class != if r.word(start) == REQUEST_PAGE { 1 } else { 2 }
        {
            return Err(Error::Shape);
        } else if (0..slot).any(|previous| {
            let other = r.allocation(ALLOCATIONS_OFFSET / 8 + previous * 8 + 1);
            let current = r.allocation(start + 1);
            other.domain == current.domain
                && other.id == current.id
                && other.generation == current.generation
        }) {
            return Err(Error::Shape);
        }
    }
    Ok(r)
}

#[cfg(test)]
mod tests {
    use super::*;
    extern crate std;
    use std::vec::Vec;

    fn initial() -> Vec<u8> {
        initial_words()
            .into_iter()
            .flat_map(u64::to_le_bytes)
            .collect()
    }
    fn put(bytes: &mut [u8], word: usize, value: u64) {
        bytes[word * 8..word * 8 + 8].copy_from_slice(&value.to_le_bytes());
    }
    #[test]
    fn initial_unpublished_and_torn_are_never_completed() {
        let mut bytes = initial();
        assert!(!decode(&bytes).unwrap().complete());
        put(&mut bytes, REVISION, 1);
        assert_eq!(decode(&bytes).unwrap_err(), Error::Unstable);
        put(&mut bytes, REVISION, 2);
        put(&mut bytes, OVERFLOW, 1);
        assert!(!decode(&bytes).unwrap().complete());
    }
    #[test]
    fn strict_wire_rejects_version_reserved_and_unpublished_payload() {
        assert_eq!(structural_tables(8), Some(105));
        assert_eq!(structural_tables(9), Some(201));
        // A reader accepts the standard and the wide image layout independently
        // of the layout used to build this instance.
        for version in [4, 5, 6, 7, 8, 9] {
            let mut bytes = initial();
            put(&mut bytes, 1, version);
            assert!(decode(&bytes).is_ok());
        }
        for (word, value) in [
            (1, u64::MAX),
            (36, 1),
            (HEADER_BYTES / 8, 1),
            (BINDING_OFFSET / 8 + 26, 1),
            (ALLOCATIONS_OFFSET / 8, 1),
        ] {
            let mut bytes = initial();
            put(&mut bytes, word, value);
            assert!(decode(&bytes).is_err(), "word={word}");
        }
        assert_eq!(decode(&[0; 8]).unwrap_err(), Error::Length);
    }
}
