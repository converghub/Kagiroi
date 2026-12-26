//! Physical execute-publication exclusion. This registry protects physical
//! spans; it contains no device protocol, service selection or DMA activation.
use alloc::vec::Vec;
use indexed_exec_rows::ExecRows;

// These stores grow in whole chunks. In the large-image profile, a fork
// may borrow unused staging storage for publication. The sum never exceeds
// the two original allocation ceilings, including their final partial chunk.
use super::chunked_records::CHUNK_ENTRIES;
const EXEC_ROW_BUDGET_MIB: usize = if cfg!(feature = "aarch64-large-user-images") {
    16
} else {
    8
};
const BASE_PUBLICATION_ROWS: usize =
    (EXEC_ROW_BUDGET_MIB << 20) / indexed_exec_rows::PUBLISHED_BYTES;
const EXEC_STAGING_ROWS_LIMIT: usize =
    (EXEC_ROW_BUDGET_MIB << 19) / indexed_exec_rows::STAGED_BYTES;
const fn allocated_rows(rows: usize) -> usize {
    rows.div_ceil(CHUNK_ENTRIES) * CHUNK_ENTRIES
}
const EXEC_ROW_STORAGE_LIMIT: usize = allocated_rows(BASE_PUBLICATION_ROWS)
    * indexed_exec_rows::PUBLISHED_BYTES
    + allocated_rows(EXEC_STAGING_ROWS_LIMIT) * indexed_exec_rows::STAGED_BYTES;
const EXEC_PUBLICATION_ROWS_LIMIT: usize = if cfg!(feature = "aarch64-large-user-images") {
    // Keep at least one staging chunk for a writer replacing a published leaf.
    (EXEC_ROW_STORAGE_LIMIT - CHUNK_ENTRIES * indexed_exec_rows::STAGED_BYTES)
        / (CHUNK_ENTRIES * indexed_exec_rows::PUBLISHED_BYTES)
        * CHUNK_ENTRIES
} else {
    BASE_PUBLICATION_ROWS
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Span {
    pub(crate) start: u64,
    pub(crate) len: u64,
}
impl Span {
    pub(crate) fn checked(start: u64, len: u64) -> Option<Self> {
        (start % 4096 == 0 && len != 0 && len % 4096 == 0 && start.checked_add(len).is_some())
            .then_some(Self { start, len })
    }
    fn overlaps(self, other: Self) -> bool {
        self.start < other.start + other.len && other.start < self.start + self.len
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct PublicationKey {
    pub(crate) root: u64,
    pub(crate) root_generation: u64,
    pub(crate) va: u64,
    pub(crate) len: u64,
}
impl PublicationKey {
    fn valid(self) -> bool {
        self.root != 0
            && self.root % 4096 == 0
            && self.root_generation != 0
            && self.va % 4096 == 0
            && matches!(self.len, 4096 | 2097152)
            && self.va.checked_add(self.len).is_some()
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Error {
    Invalid,
    Conflict,
    Capacity,
    NoMemory,
    Stale,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ExecReserveError {
    Invalid,
    PhysicalFence,
    RetiringRoot,
    StagingLimit,
    PublicationLimit,
    StagingStorage,
    PublicationStorage,
    NonceExhausted,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct ExecRow<N = u64> {
    key: PublicationKey,
    physical_start: u64,
    nonce: N,
}

impl<N> ExecRow<N> {
    // Both writer admission routes require the physical and virtual lengths
    // to agree. Preserve the canonical length in the publication key.
    fn span(self) -> Span {
        Span {
            start: self.physical_start,
            len: self.key.len,
        }
    }
}
// Only the dense rows carry rights. The buckets locate candidates by full
// publication key; the caller still compares the exact span and nonce.
mod indexed_exec_rows {
    use super::{ExecRow, PublicationKey};
    use crate::memory::page_resource_publication::MappingDependencyRegistryV1;

    use super::super::chunked_records::{PageHashDirectory, mix_page_key};
    pub(super) const PUBLISHED_BYTES: usize = core::mem::size_of::<Entry<()>>();
    pub(super) const STAGED_BYTES: usize = core::mem::size_of::<Entry<u64>>();
    const PAGE_SHIFT: u32 = 12;
    const OFFSET_MASK: u64 = (1 << PAGE_SHIFT) - 1;
    const LINK_LIMIT: u32 = 1 << (2 * PAGE_SHIFT);
    const _: () = assert!(super::EXEC_PUBLICATION_ROWS_LIMIT < LINK_LIMIT as usize);
    const _: () = assert!(super::EXEC_STAGING_ROWS_LIMIT < LINK_LIMIT as usize);

    // Every admitted address is page-aligned. Store the 24-bit hash-chain
    // link in the two page offsets and the leaf size in bit 0 of the root.
    // No address bits or root-generation bits are dropped. Only a reservation
    // carries a nonce; published rows describe the committed mapping itself.
    struct Entry<N> {
        root_and_size: u64,
        root_generation: u64,
        va_and_link_low: u64,
        physical_and_link_high: u64,
        nonce: N,
    }

    impl<N: Copy> Entry<N> {
        fn new(row: ExecRow<N>, next: u32) -> Self {
            debug_assert!(row.key.valid());
            debug_assert_eq!(row.physical_start & OFFSET_MASK, 0);
            let mut entry = Self {
                root_and_size: row.key.root | u64::from(row.key.len == 2 * 1024 * 1024),
                root_generation: row.key.root_generation,
                va_and_link_low: row.key.va,
                physical_and_link_high: row.physical_start,
                nonce: row.nonce,
            };
            entry.set_next(next);
            entry
        }

        fn row(&self) -> ExecRow<N> {
            ExecRow {
                key: PublicationKey {
                    root: self.root_and_size & !1,
                    root_generation: self.root_generation,
                    va: self.va_and_link_low & !OFFSET_MASK,
                    len: if self.root_and_size & 1 == 0 {
                        4096
                    } else {
                        2 * 1024 * 1024
                    },
                },
                physical_start: self.physical_and_link_high & !OFFSET_MASK,
                nonce: self.nonce,
            }
        }

        fn next(&self) -> u32 {
            let low = self.va_and_link_low & OFFSET_MASK;
            let high = self.physical_and_link_high & OFFSET_MASK;
            (high << PAGE_SHIFT | low) as u32
        }

        fn set_next(&mut self, next: u32) {
            assert!(
                next < LINK_LIMIT,
                "execute publication link exceeds registry limit"
            );
            let next = u64::from(next);
            self.va_and_link_low = (self.va_and_link_low & !OFFSET_MASK) | (next & OFFSET_MASK);
            self.physical_and_link_high =
                (self.physical_and_link_high & !OFFSET_MASK) | (next >> PAGE_SHIFT);
        }
    }

    pub(super) struct ExecRows<N = u64> {
        rows: MappingDependencyRegistryV1<Entry<N>>,
        heads: PageHashDirectory,
    }

    fn hash(key: PublicationKey) -> u64 {
        let pages = (key.va >> 12)
            ^ (key.root >> 12).rotate_left(17)
            ^ key.root_generation.rotate_left(31)
            ^ key.len.rotate_left(7);
        mix_page_key(pages)
    }

    // Slot zero is represented by a nonzero head.
    fn link(index: usize) -> u32 {
        u32::try_from(index + 1).expect("bounded execute publication row")
    }

    impl<N: Copy> ExecRows<N> {
        pub(super) const fn new() -> Self {
            Self {
                rows: MappingDependencyRegistryV1::new(),
                heads: PageHashDirectory::new(),
            }
        }
        pub(super) fn len(&self) -> usize {
            self.rows.len()
        }
        pub(super) fn capacity(&self) -> usize {
            self.rows.capacity()
        }
        pub(super) fn reserve_slots(&mut self, count: usize) -> Result<(), super::Error> {
            self.rows
                .reserve_slots(count)
                .map_err(|_| super::Error::NoMemory)?;
            self.heads
                .reserve_for(self.rows.len() + count, |directory, mut link| {
                    while link != 0 {
                        let entry = &mut self.rows[(link - 1) as usize];
                        let next = entry.next();
                        entry.set_next(directory.prepend(hash(entry.row().key), link));
                        link = next;
                    }
                })
                .map_err(|_| super::Error::NoMemory)
        }
        pub(super) fn trim_spare_after(&mut self, promised_rows: usize) {
            self.rows.trim_spare_after(promised_rows);
        }
        pub(super) fn row(&self, index: usize) -> ExecRow<N> {
            self.rows[index].row()
        }
        pub(super) fn iter(&self) -> impl Iterator<Item = ExecRow<N>> + '_ {
            self.rows.iter().map(Entry::row)
        }
        pub(super) fn position(
            &self,
            key: PublicationKey,
            matches: impl Fn(&ExecRow<N>) -> bool,
        ) -> Option<usize> {
            let mut current = self.heads.head(hash(key));
            let mut first = None;
            while current != 0 {
                let index = (current - 1) as usize;
                let entry = &self.rows[index];
                let row = entry.row();
                if row.key == key && matches(&row) {
                    // Original dense iteration selected the lowest position
                    // when two independent reservations shared a key and span.
                    first = Some(first.map_or(index, |other: usize| other.min(index)));
                }
                current = entry.next();
            }
            first
        }
        pub(super) fn contains(&self, key: PublicationKey) -> bool {
            let mut current = self.heads.head(hash(key));
            while current != 0 {
                let entry = &self.rows[(current - 1) as usize];
                if entry.row().key == key {
                    return true;
                }
                current = entry.next();
            }
            false
        }
        pub(super) fn push_reserved(&mut self, row: ExecRow<N>) {
            let next = self.heads.prepend(hash(row.key), link(self.len()));
            self.rows.push_reserved(Entry::new(row, next));
        }

        // Update the sole inbound link before moving or removing a dense row.
        fn replace_link(&mut self, key: PublicationKey, old: u32, new: u32) {
            let head = self.heads.head_mut(hash(key));
            if *head == old {
                *head = new;
                return;
            }
            let mut current = *head;
            while current != 0 {
                let entry = &mut self.rows[(current - 1) as usize];
                if entry.next() == old {
                    entry.set_next(new);
                    return;
                }
                current = entry.next();
            }
            panic!("execute publication bucket lost its row");
        }

        pub(super) fn swap_remove(&mut self, index: usize) {
            let removed = &self.rows[index];
            self.replace_link(removed.row().key, link(index), removed.next());
            let last = self.len() - 1;
            if index != last {
                self.replace_link(self.rows[last].row().key, link(last), link(index));
            }
            self.rows.swap_remove(index);
        }
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[allow(
    dead_code,
    reason = "probe fence scan/owner adapter is being connected; no BME caller exists yet"
)]
enum FencePhase {
    Pending,
    Active,
    Quarantined,
}
#[allow(
    dead_code,
    reason = "actual probe alias-scan and terminal owner adapter is in progress"
)]
struct FenceRow {
    nonce: u64,
    spans: Vec<Span>,
    phase: FencePhase,
    cpu_write: Option<CpuWriteSealRow>,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct CpuWriteSealRow {
    nonce: u64,
    phase: FencePhase,
}
/// Private correlation of the original actual parent fence, never a proof bool.
pub(crate) struct CpuWriteSealToken {
    parent: u64,
    nonce: u64,
}

/// Tokens are private custody correlation, not numeric resource authority.
#[derive(Debug)]
pub(crate) struct ExecToken {
    key: PublicationKey,
    span: Span,
    nonce: u64,
}
#[derive(Debug)]
#[allow(
    dead_code,
    reason = "private probe fence owner connection is in progress"
)]
pub(crate) struct FenceToken {
    nonce: u64,
}
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct WriterReservation {
    key: PublicationKey,
    after: Option<Span>,
    nonce: u64,
    owns_stage: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct RootRetirementRow {
    root: u64,
    generation: u64,
    nonce: u64,
}
/// Private linear reservation. Dropping it never retires executable rows.
#[derive(Debug)]
pub(crate) struct RootRetirementToken {
    row: RootRetirementRow,
}

pub(crate) struct Registry {
    staged: ExecRows,
    published: ExecRows<()>,
    fences: Vec<FenceRow>,
    retiring_roots: [Option<RootRetirementRow>; 64],
    next_nonce: u64,
}
impl Registry {
    pub(crate) const fn new() -> Self {
        Self {
            staged: ExecRows::new(),
            published: ExecRows::new(),
            fences: Vec::new(),
            retiring_roots: [None; 64],
            next_nonce: 1,
        }
    }
    fn nonce(&mut self) -> Result<u64, Error> {
        let nonce = self.next_nonce;
        self.next_nonce = nonce.checked_add(1).ok_or(Error::Capacity)?;
        Ok(nonce)
    }
    fn unfenced(&self, span: Span) -> bool {
        self.fences
            .iter()
            .all(|f| f.spans.iter().all(|s| !s.overlaps(span)))
    }
    pub(crate) fn validate_cpu_write_publication(
        &self,
        key: PublicationKey,
        after: Option<Span>,
    ) -> Result<(), Error> {
        if !key.valid() {
            return Err(Error::Invalid);
        }
        if let Some(span) = after {
            if Span::checked(span.start, span.len) != Some(span) || span.len != key.len {
                return Err(Error::Invalid);
            }
            if self
                .fences
                .iter()
                .any(|f| f.cpu_write.is_some() && f.spans.iter().any(|s| s.overlaps(span)))
            {
                return Err(Error::Conflict);
            }
        }
        Ok(())
    }
    #[cfg(any(test, target_arch = "aarch64"))]
    pub(crate) fn data_leaf_root_available(&self, root: u64) -> bool {
        root != 0
            && !self
                .retiring_roots
                .iter()
                .flatten()
                .any(|row| row.root == root)
    }

    #[cfg(any(test, target_arch = "aarch64"))]
    pub(crate) fn validate_data_leaf_writer(
        &self,
        key: PublicationKey,
        writable_span: Option<Span>,
    ) -> Result<(), Error> {
        if self.staged.contains(key) || self.published.contains(key) {
            // An executable publication owner must use its individual writer.
            return Err(Error::Conflict);
        }
        self.validate_cpu_write_publication(key, writable_span)
    }

    pub(crate) fn validate_cpu_cache_effect(
        &self,
        span: Span,
        whole_page_invalidate: bool,
    ) -> Result<(), Error> {
        if Span::checked(span.start, span.len) != Some(span) {
            return Err(Error::Invalid);
        }
        if !whole_page_invalidate
            && self
                .fences
                .iter()
                .any(|f| f.cpu_write.is_some() && f.spans.iter().any(|s| s.overlaps(span)))
        {
            return Err(Error::Conflict);
        }
        Ok(())
    }
    pub(crate) fn reserve_cpu_write_seal(
        &mut self,
        parent: &FenceToken,
    ) -> Result<CpuWriteSealToken, Error> {
        let i = self
            .fences
            .iter()
            .position(|r| {
                r.nonce == parent.nonce && r.phase == FencePhase::Active && r.cpu_write.is_none()
            })
            .ok_or(Error::Stale)?;
        let nonce = self.nonce()?;
        self.fences[i].cpu_write = Some(CpuWriteSealRow {
            nonce,
            phase: FencePhase::Pending,
        });
        Ok(CpuWriteSealToken {
            parent: parent.nonce,
            nonce,
        })
    }
    pub(crate) fn activate_cpu_write_seal_after_actual_scan(
        &mut self,
        token: &CpuWriteSealToken,
    ) -> Result<(), Error> {
        let seal = self
            .fences
            .iter_mut()
            .find(|r| r.nonce == token.parent && r.phase == FencePhase::Active)
            .and_then(|r| r.cpu_write.as_mut())
            .filter(|s| s.nonce == token.nonce && s.phase == FencePhase::Pending)
            .ok_or(Error::Stale)?;
        seal.phase = FencePhase::Active;
        Ok(())
    }
    pub(crate) fn quarantine_cpu_write_seal(
        &mut self,
        token: &CpuWriteSealToken,
    ) -> Result<(), Error> {
        let seal = self
            .fences
            .iter_mut()
            .find(|r| r.nonce == token.parent)
            .and_then(|r| r.cpu_write.as_mut())
            .filter(|s| s.nonce == token.nonce)
            .ok_or(Error::Stale)?;
        seal.phase = FencePhase::Quarantined;
        Ok(())
    }
    pub(crate) fn cpu_write_seal_is_current(&self, token: &CpuWriteSealToken) -> bool {
        self.fences.iter().any(|r| {
            r.nonce == token.parent
                && r.phase == FencePhase::Active
                && r.cpu_write
                    .is_some_and(|s| s.nonce == token.nonce && s.phase == FencePhase::Active)
        })
    }
    pub(crate) fn validate_kernel_cache_mutation(&self, span: Span) -> Result<(), Error> {
        if Span::checked(span.start, span.len) != Some(span) {
            return Err(Error::Invalid);
        }
        self.unfenced(span).then_some(()).ok_or(Error::Conflict)
    }
    pub(crate) fn exec_row_counts(&self) -> (usize, usize) {
        (self.published.len(), self.staged.len())
    }
    pub(crate) fn reserve_exec(
        &mut self,
        key: PublicationKey,
        span: Span,
    ) -> Result<ExecToken, ExecReserveError> {
        if !key.valid() || Span::checked(span.start, span.len) != Some(span) || span.len != key.len
        {
            return Err(ExecReserveError::Invalid);
        }
        if !self.unfenced(span) {
            return Err(ExecReserveError::PhysicalFence);
        }
        if self
            .retiring_roots
            .iter()
            .flatten()
            .any(|r| r.root == key.root)
        {
            return Err(ExecReserveError::RetiringRoot);
        }
        self.reserve_exec_storage(key, true)?;
        let nonce = self.nonce().map_err(|_| ExecReserveError::NonceExhausted)?;
        self.staged.push_reserved(ExecRow {
            key,
            physical_start: span.start,
            nonce,
        });
        Ok(ExecToken { key, span, nonce })
    }
    fn reserve_exec_storage(
        &mut self,
        key: PublicationKey,
        reserve_replacement_credit: bool,
    ) -> Result<(), ExecReserveError> {
        let staged = self.staged.len();
        let published = self.published.len();
        if staged == EXEC_STAGING_ROWS_LIMIT {
            return Err(ExecReserveError::StagingLimit);
        }
        let outstanding = published + staged;
        let needed = if (!reserve_replacement_credit || outstanding >= BASE_PUBLICATION_ROWS)
            && self.published.contains(key)
        {
            // A replacement has a published slot. Preserve every credit already
            // promised to outstanding tokens, including credits borrowed by a
            // previous reservation, before trimming either store.
            let held = outstanding.min(self.published.capacity());
            if reserve_replacement_credit {
                held.max(BASE_PUBLICATION_ROWS)
            } else {
                held
            }
        } else {
            outstanding + 1
        };
        if needed > EXEC_PUBLICATION_ROWS_LIMIT {
            return Err(ExecReserveError::PublicationLimit);
        }
        let staged_needed = staged + 1;
        if cfg!(feature = "aarch64-large-user-images")
            && (needed > self.published.capacity() || staged_needed > self.staged.capacity())
        {
            let publication_rows = allocated_rows(needed);
            let staging_rows = allocated_rows(staged_needed);
            let bytes =
                |p, s| p * indexed_exec_rows::PUBLISHED_BYTES + s * indexed_exec_rows::STAGED_BYTES;
            if bytes(publication_rows, staging_rows) > EXEC_ROW_STORAGE_LIMIT {
                return Err(ExecReserveError::PublicationLimit);
            }
            if bytes(
                publication_rows.max(self.published.capacity()),
                staging_rows.max(self.staged.capacity()),
            ) > EXEC_ROW_STORAGE_LIMIT
            {
                self.published.trim_spare_after(needed);
                self.staged.trim_spare_after(staged_needed);
            }
        }
        self.staged
            .reserve_slots(1)
            .map_err(|_| ExecReserveError::StagingStorage)?;
        self.published
            .reserve_slots(needed - published)
            .map_err(|_| ExecReserveError::PublicationStorage)
    }
    /// A stage that never wrote a descriptor or whose exact rollback/TLBI
    /// completed may consume this token. Unknown callers retain it.
    pub(crate) fn abort_exec_known(&mut self, token: ExecToken) -> Result<(), Error> {
        let index = self
            .staged
            .position(token.key, |r| {
                r.span() == token.span && r.nonce == token.nonce
            })
            .ok_or(Error::Stale)?;
        self.staged.swap_remove(index);
        Ok(())
    }
    /// The caller holds this registry critical section through its exact
    /// descriptor CAS and TLBI. Capacity is reserved before the first store.
    pub(crate) fn prepare_writer(
        &mut self,
        key: PublicationKey,
        after: Option<Span>,
    ) -> Result<WriterReservation, Error> {
        if !key.valid() {
            return Err(Error::Invalid);
        }
        if let Some(span) = after {
            if Span::checked(span.start, span.len) != Some(span) || span.len != key.len {
                return Err(Error::Invalid);
            }
            if !self.unfenced(span) {
                return Err(Error::Conflict);
            }
            if self
                .retiring_roots
                .iter()
                .flatten()
                .any(|r| r.root == key.root)
            {
                return Err(Error::Conflict);
            }
            if let Some(index) = self.staged.position(key, |r| r.span() == span) {
                let row = self.staged.row(index);
                if !self.published.contains(key)
                    && self.published.len() == EXEC_PUBLICATION_ROWS_LIMIT
                {
                    return Err(Error::Capacity);
                }
                return Ok(WriterReservation {
                    key,
                    after,
                    nonce: row.nonce,
                    owns_stage: false,
                });
            }
            if self
                .retiring_roots
                .iter()
                .flatten()
                .any(|r| r.root == key.root)
            {
                return Err(Error::Conflict);
            }
            self.reserve_exec_storage(key, false).map_err(|e| match e {
                ExecReserveError::StagingStorage | ExecReserveError::PublicationStorage => {
                    Error::NoMemory
                }
                _ => Error::Capacity,
            })?;
            let nonce = self.nonce()?;
            self.staged.push_reserved(ExecRow {
                key,
                physical_start: span.start,
                nonce,
            });
            return Ok(WriterReservation {
                key,
                after,
                nonce,
                owns_stage: true,
            });
        }
        // NX/unmap has no candidate and needs neither heap nor nonce. This
        // path also serves exact rollback after another descriptor changed.
        Ok(WriterReservation {
            key,
            after,
            nonce: 0,
            owns_stage: false,
        })
    }
    /// Called only after the selected exact writer completed descriptor/TLBI.
    /// Staged reservations remain separate through hidden/visible publication.
    pub(crate) fn complete_writer_known(&mut self, reservation: WriterReservation) {
        let WriterReservation {
            key,
            after,
            nonce,
            owns_stage,
        } = reservation;
        if let Some(span) = after.filter(|_| owns_stage) {
            let index = self
                .staged
                .position(key, |row| row.span() == span && row.nonce == nonce)
                .unwrap_or_else(|| panic!("physical writer reservation lost"));
            self.staged.swap_remove(index);
        }
        let previous = self.published.position(key, |_| true);
        if let Some(index) = previous {
            self.published.swap_remove(index);
        }
        if let Some(span) = after {
            if self.published.len() == self.published.capacity() || !self.unfenced(span) {
                panic!("physical publication preparation lost");
            }
            self.published.push_reserved(ExecRow {
                key,
                physical_start: span.start,
                nonce: (),
            });
        }
    }
    pub(crate) fn cancel_writer_known(
        &mut self,
        reservation: WriterReservation,
    ) -> Result<(), Error> {
        if let Some(span) = reservation.after.filter(|_| reservation.owns_stage) {
            self.abort_exec_known(ExecToken {
                key: reservation.key,
                span,
                nonce: reservation.nonce,
            })?;
        }
        Ok(())
    }

    /// The architecture retains exact root exclusion beside this reservation.
    /// Fixed storage makes arm allocation-free after the RES frontier.
    pub(crate) fn prepare_root_retirement(
        &mut self,
        root: u64,
        generation: u64,
    ) -> Result<RootRetirementToken, Error> {
        if root == 0 || root % 4096 != 0 || generation == 0 {
            return Err(Error::Invalid);
        }
        if self.retiring_roots.iter().flatten().any(|r| r.root == root)
            || self.staged.iter().any(|r| r.key.root == root)
            || self
                .published
                .iter()
                .any(|r| r.key.root == root && r.key.root_generation != generation)
        {
            return Err(Error::Conflict);
        }
        let slot = self
            .retiring_roots
            .iter()
            .position(Option::is_none)
            .ok_or(Error::Capacity)?;
        let row = RootRetirementRow {
            root,
            generation,
            nonce: self.nonce()?,
        };
        self.retiring_roots[slot] = Some(row);
        Ok(RootRetirementToken { row })
    }
    pub(crate) fn cancel_root_retirement_before_effects(
        &mut self,
        token: RootRetirementToken,
    ) -> Result<(), Error> {
        let slot = self
            .retiring_roots
            .iter()
            .position(|r| *r == Some(token.row))
            .ok_or(Error::Stale)?;
        self.retiring_roots[slot] = None;
        Ok(())
    }
    /// Only the adapter consuming the private architecture cutover/TLBI
    /// receipt may call this. The exact root generation, never PA alone, retires.
    pub(crate) fn complete_root_retirement_known(
        &mut self,
        token: RootRetirementToken,
        root: u64,
        generation: u64,
    ) -> Result<(), Error> {
        if token.row.root != root || token.row.generation != generation {
            return Err(Error::Stale);
        }
        let slot = self
            .retiring_roots
            .iter()
            .position(|r| *r == Some(token.row))
            .ok_or(Error::Stale)?;
        if self.staged.iter().any(|r| r.key.root == root) {
            return Err(Error::Conflict);
        }
        let mut index = 0;
        while index < self.published.len() {
            let key = self.published.row(index).key;
            if key.root == root && key.root_generation == generation {
                self.published.swap_remove(index);
            } else {
                index += 1;
            }
        }
        self.retiring_roots[slot] = None;
        Ok(())
    }
    /// Reserve Pending before scanning actual descriptors. Both pending and
    /// active/quarantined rows exclude executable staging and writers.
    #[allow(
        dead_code,
        reason = "actual alias scan and probe owner must precede BME; adapter connection in progress"
    )]
    pub(crate) fn reserve_fence(&mut self, mut spans: Vec<Span>) -> Result<FenceToken, Error> {
        if spans.is_empty()
            || spans.len() > abi::iommu_control::MAX_MAP_RUN_PAGES_V2
            || spans
                .iter()
                .any(|s| Span::checked(s.start, s.len) != Some(*s))
        {
            return Err(Error::Invalid);
        }
        // Canonicalize before allocating a nonce or retaining a fence. An
        // overlapping/duplicate input must not mint ambiguous custody.
        spans.sort_unstable_by_key(|span| span.start);
        if spans.windows(2).any(|pair| pair[0].overlaps(pair[1])) {
            return Err(Error::Invalid);
        }
        if spans.iter().any(|s| {
            !self.unfenced(*s)
                || self
                    .staged
                    .iter()
                    .map(ExecRow::span)
                    .chain(self.published.iter().map(ExecRow::span))
                    .any(|span| span.overlaps(*s))
        }) {
            return Err(Error::Conflict);
        }
        if self.fences.len() == 64 {
            return Err(Error::Capacity);
        }
        self.fences.try_reserve(1).map_err(|_| Error::Capacity)?;
        let nonce = self.nonce()?;
        self.fences.push(FenceRow {
            nonce,
            spans,
            phase: FencePhase::Pending,
            cpu_write: None,
        });
        Ok(FenceToken { nonce })
    }
    #[allow(
        dead_code,
        reason = "actual PTE scan adapter connection in progress; never called with a bool"
    )]
    pub(crate) fn activate_fence_after_actual_scan(
        &mut self,
        token: &FenceToken,
    ) -> Result<(), Error> {
        let row = self
            .fences
            .iter_mut()
            .find(|f| f.nonce == token.nonce && f.phase == FencePhase::Pending)
            .ok_or(Error::Stale)?;
        row.phase = FencePhase::Active;
        Ok(())
    }
    #[allow(
        dead_code,
        reason = "private probe owner connection in progress; unknown never releases this row"
    )]
    pub(crate) fn quarantine_fence(&mut self, token: &FenceToken) -> Result<(), Error> {
        let row = self
            .fences
            .iter_mut()
            .find(|f| f.nonce == token.nonce)
            .ok_or(Error::Stale)?;
        row.phase = FencePhase::Quarantined;
        Ok(())
    }
    #[cfg(any(target_arch = "aarch64", test))]
    pub(crate) fn active_fence_is_current(&self, token: &FenceToken) -> bool {
        self.fences
            .iter()
            .any(|row| row.nonce == token.nonce && row.phase == FencePhase::Active)
    }
    /// Only the memory adapter consuming an actual resource hardware terminal
    /// calls this. Wrong/Pending/unknown quarantine cannot release any span.
    #[cfg(any(target_arch = "aarch64", test))]
    pub(crate) fn retire_active_fence_after_hardware_terminal(
        &mut self,
        token: FenceToken,
    ) -> Result<(), (Error, FenceToken)> {
        let Some(index) = self.fences.iter().position(|row| {
            row.nonce == token.nonce
                && row.phase == FencePhase::Active
                && row.cpu_write.is_none_or(|s| s.phase == FencePhase::Active)
        }) else {
            return Err((Error::Stale, token));
        };
        self.fences.swap_remove(index);
        Ok(())
    }
    /// Only the still-private Pending scan owner may cancel before any arm
    /// handoff. Active/quarantined rows and stale nonces remain protected.
    #[allow(
        dead_code,
        reason = "pending scan adapter connection precedes diagnostic BME"
    )]
    pub(crate) fn cancel_pending_fence_before_arm(
        &mut self,
        token: FenceToken,
    ) -> Result<(), (Error, FenceToken)> {
        let Some(index) = self
            .fences
            .iter()
            .position(|row| row.nonce == token.nonce && row.phase == FencePhase::Pending)
        else {
            return Err((Error::Stale, token));
        };
        self.fences.swap_remove(index);
        Ok(())
    }
    // No Drop release, bool-based retirement or public digest conversion.
    // Resource adapter will supply an exact private hardware-terminal receipt.
}

#[cfg(test)]
mod cpu_write_tests {
    use super::*;
    fn key(len: u64) -> PublicationKey {
        PublicationKey {
            root: 0x8000,
            root_generation: 1,
            va: 0x400000,
            len,
        }
    }
    fn span() -> Span {
        Span::checked(0x200000, 4096).unwrap()
    }
    #[test]
    fn batch_retirement_only_admits_a_rollback_allowed_by_the_cpu_write_seal() {
        let mut registry = Registry::new();
        let fence = registry.reserve_fence(alloc::vec![span()]).unwrap();
        registry.activate_fence_after_actual_scan(&fence).unwrap();
        let _seal = registry.reserve_cpu_write_seal(&fence).unwrap();
        assert_eq!(
            registry.validate_data_leaf_writer(key(4096), Some(span())),
            Err(Error::Conflict),
        );
        assert_eq!(registry.validate_data_leaf_writer(key(4096), None), Ok(()));
        assert_eq!(
            Registry::new().validate_data_leaf_writer(key(4096), Some(span())),
            Ok(())
        );
    }

    #[test]
    fn batch_retirement_keeps_staged_and_published_executable_owners_on_the_ordinary_path() {
        let mut registry = Registry::new();
        let token = registry.reserve_exec(key(4096), span()).unwrap();
        assert_eq!(
            registry.validate_data_leaf_writer(key(4096), None),
            Err(Error::Conflict)
        );
        let writer = registry.prepare_writer(key(4096), Some(span())).unwrap();
        registry.complete_writer_known(writer);
        registry.abort_exec_known(token).unwrap();
        assert_eq!(
            registry.validate_data_leaf_writer(key(4096), None),
            Err(Error::Conflict)
        );
    }

    #[test]
    fn batch_retirement_never_enters_a_retiring_root() {
        let mut registry = Registry::new();
        let root = key(4096).root;
        assert!(registry.data_leaf_root_available(root));
        let _retirement = registry.prepare_root_retirement(root, 9).unwrap();
        assert!(!registry.data_leaf_root_available(root));
        assert!(registry.data_leaf_root_available(root + 4096));
    }

    #[test]
    fn readonly_frame_cache_selector_never_executes_through_the_user_leaf() {
        // Native regression: DC IVAC at a sealed RO UVA took an EL1 abort.
        // The shared fence contract below still rejects all writeback effects.
        let source = include_str!("../arch/aarch64/syscall/wait_memcpy_reclaim.rs");
        let cache = source.split_once("fn sys_exo_cache_maint(").unwrap().1;
        let selected = cache.split_once("if use_uva {").unwrap().1;
        let verified = selected.find("if pa_base != phys {").unwrap();
        let guard = selected.find("CpuCacheEffectGuard::prepare(").unwrap();
        let alias = selected
            .find("phys_to_virt(phys + page_off as u64)")
            .unwrap();
        let effect = selected.find("cache_invalidate_range(ptr, len)").unwrap();
        assert!(verified < guard && guard < alias && alias < effect);
        for effect in [
            "cache_clean_range",
            "cache_invalidate_range",
            "cache_clean_invalidate_range",
        ] {
            assert!(!selected.contains(&alloc::format!("{effect}(uva as")));
        }
        assert!(selected.contains("page_off == 0"));
        assert!(selected.contains("len == PAGE_SIZE"));
        assert!(selected.contains("&& page_discard_safe"));
    }
    #[test]
    fn pending_active_and_quarantined_seals_block_rw_and_writeback_but_allow_ro_unmap_discard() {
        let mut r = Registry::new();
        let p = r.reserve_fence(alloc::vec![span()]).unwrap();
        r.activate_fence_after_actual_scan(&p).unwrap();
        let s = r.reserve_cpu_write_seal(&p).unwrap();
        for phase in 0..3 {
            if phase == 1 {
                r.activate_cpu_write_seal_after_actual_scan(&s).unwrap();
            }
            if phase == 2 {
                r.quarantine_cpu_write_seal(&s).unwrap();
            }
            assert_eq!(
                r.validate_cpu_write_publication(key(4096), Some(span())),
                Err(Error::Conflict)
            );
            assert_eq!(r.validate_cpu_write_publication(key(4096), None), Ok(()));
            assert_eq!(
                r.validate_cpu_cache_effect(span(), false),
                Err(Error::Conflict)
            );
            assert_eq!(r.validate_cpu_cache_effect(span(), true), Ok(()));
            assert!(
                r.validate_cpu_write_publication(
                    key(4096),
                    Some(Span::checked(0x210000, 4096).unwrap())
                )
                .is_ok()
            );
            assert_eq!(
                r.validate_cpu_write_publication(
                    key(2097152),
                    Some(Span::checked(0x200000, 2097152).unwrap())
                ),
                Err(Error::Conflict)
            );
            assert_eq!(r.cpu_write_seal_is_current(&s), phase == 1);
        }
    }
    #[test]
    fn exact_active_parent_retires_both_seals_atomically_and_rejects_pending_or_stale_owner() {
        let mut r = Registry::new();
        let p = r.reserve_fence(alloc::vec![span()]).unwrap();
        r.activate_fence_after_actual_scan(&p).unwrap();
        let s = r.reserve_cpu_write_seal(&p).unwrap();
        assert!(r.reserve_cpu_write_seal(&p).is_err());
        let (_, p) = r
            .retire_active_fence_after_hardware_terminal(p)
            .unwrap_err();
        assert_eq!(
            r.validate_cpu_write_publication(key(4096), Some(span())),
            Err(Error::Conflict)
        );
        let stale = CpuWriteSealToken {
            parent: s.parent,
            nonce: s.nonce + 1,
        };
        assert!(r.activate_cpu_write_seal_after_actual_scan(&stale).is_err());
        r.activate_cpu_write_seal_after_actual_scan(&s).unwrap();
        r.retire_active_fence_after_hardware_terminal(p).unwrap();
        assert!(!r.cpu_write_seal_is_current(&s));
        assert_eq!(
            r.validate_cpu_write_publication(key(4096), Some(span())),
            Ok(())
        );
        assert!(r.reserve_fence(alloc::vec![span()]).is_ok());
    }
    #[test]
    fn quarantine_or_invalid_shape_never_unmasks_a_cpu_write_span() {
        let mut r = Registry::new();
        let p = r.reserve_fence(alloc::vec![span()]).unwrap();
        r.activate_fence_after_actual_scan(&p).unwrap();
        let s = r.reserve_cpu_write_seal(&p).unwrap();
        r.quarantine_cpu_write_seal(&s).unwrap();
        assert!(r.retire_active_fence_after_hardware_terminal(p).is_err());
        assert_eq!(
            r.validate_cpu_write_publication(key(4096), Some(span())),
            Err(Error::Conflict)
        );
        assert_eq!(
            r.validate_cpu_write_publication(
                key(4096),
                Some(Span {
                    start: u64::MAX,
                    len: 4096
                })
            ),
            Err(Error::Invalid)
        );
        assert_eq!(
            r.validate_cpu_cache_effect(
                Span {
                    start: 1,
                    len: 4096
                },
                true
            ),
            Err(Error::Invalid)
        );
    }
}

#[cfg(test)]
mod hardware_retirement_tests {
    use super::*;
    #[test]
    fn only_same_active_owner_can_retire_and_nonce_is_never_reused() {
        let mut registry = Registry::new();
        let span = Span::checked(0x200000, 4096).unwrap();
        let pending = registry.reserve_fence(alloc::vec![span]).unwrap();
        let original = pending.nonce;
        let (_, pending) = registry
            .retire_active_fence_after_hardware_terminal(pending)
            .unwrap_err();
        assert!(matches!(
            registry.reserve_fence(alloc::vec![span]),
            Err(Error::Conflict)
        ));
        registry.activate_fence_after_actual_scan(&pending).unwrap();
        let foreign = FenceToken {
            nonce: original + 1,
        };
        assert!(
            registry
                .retire_active_fence_after_hardware_terminal(foreign)
                .is_err()
        );
        assert!(registry.active_fence_is_current(&pending));
        registry
            .retire_active_fence_after_hardware_terminal(pending)
            .unwrap();
        let next = registry.reserve_fence(alloc::vec![span]).unwrap();
        assert!(next.nonce > original);
        registry.activate_fence_after_actual_scan(&next).unwrap();
        registry.quarantine_fence(&next).unwrap();
        let (_, retained) = registry
            .retire_active_fence_after_hardware_terminal(next)
            .unwrap_err();
        assert_eq!(retained.nonce, original + 1);
        assert!(matches!(
            registry.reserve_fence(alloc::vec![span]),
            Err(Error::Conflict)
        ));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn key() -> PublicationKey {
        PublicationKey {
            root: 0x900000,
            root_generation: 3,
            va: 0x400000,
            len: 4096,
        }
    }
    fn span() -> Span {
        Span::checked(0x120000, 4096).unwrap()
    }
    #[test]
    fn staged_hidden_and_published_execution_all_exclude_a_physical_fence() {
        let mut r = Registry::new();
        let token = r.reserve_exec(key(), span()).unwrap();
        assert!(matches!(
            r.reserve_fence(alloc::vec![span()]),
            Err(Error::Conflict)
        ));
        let writer = r.prepare_writer(key(), Some(span())).unwrap();
        r.complete_writer_known(writer);
        r.abort_exec_known(token).unwrap();
        assert!(matches!(
            r.reserve_fence(alloc::vec![span()]),
            Err(Error::Conflict)
        ));
        let writer = r.prepare_writer(key(), None).unwrap();
        r.complete_writer_known(writer);
        assert!(r.reserve_fence(alloc::vec![span()]).is_ok());
    }
    #[test]
    fn pending_active_and_unknown_fences_reject_exec_stage_and_direct_writer() {
        let mut r = Registry::new();
        let token = r.reserve_fence(alloc::vec![span()]).unwrap();
        for phase in 0..3 {
            if phase == 1 {
                r.activate_fence_after_actual_scan(&token).unwrap();
            }
            if phase == 2 {
                r.quarantine_fence(&token).unwrap();
            }
            assert!(matches!(
                r.reserve_exec(key(), span()),
                Err(ExecReserveError::PhysicalFence)
            ));
            assert_eq!(r.prepare_writer(key(), Some(span())), Err(Error::Conflict));
            assert!(r.prepare_writer(key(), None).is_ok());
        }
    }

    #[test]
    fn only_exact_pending_scan_owner_cancels_before_arm() {
        let mut registry = Registry::new();
        let token = registry.reserve_fence(alloc::vec![span()]).unwrap();
        assert!(!registry.active_fence_is_current(&token));
        let fake = FenceToken {
            nonce: token.nonce + 1,
        };
        assert!(matches!(
            registry.cancel_pending_fence_before_arm(fake),
            Err((Error::Stale, _))
        ));
        assert!(matches!(
            registry.reserve_exec(key(), span()),
            Err(ExecReserveError::PhysicalFence)
        ));
        registry.cancel_pending_fence_before_arm(token).unwrap();
        let staged = registry.reserve_exec(key(), span()).unwrap();
        registry.abort_exec_known(staged).unwrap();
        let token = registry.reserve_fence(alloc::vec![span()]).unwrap();
        registry.activate_fence_after_actual_scan(&token).unwrap();
        assert!(registry.active_fence_is_current(&token));
        let (error, token) = registry.cancel_pending_fence_before_arm(token).unwrap_err();
        assert_eq!(error, Error::Stale);
        registry.quarantine_fence(&token).unwrap();
        assert!(!registry.active_fence_is_current(&token));
        assert!(matches!(
            registry.cancel_pending_fence_before_arm(token),
            Err((Error::Stale, _))
        ));
        assert!(matches!(
            registry.reserve_exec(key(), span()),
            Err(ExecReserveError::PhysicalFence)
        ));
    }

    #[test]
    fn kernel_cache_writer_cannot_change_a_fenced_block_in_any_phase() {
        let mut registry = Registry::new();
        let frame = Span::checked(0x201000, 4096).unwrap();
        let block = Span::checked(0x200000, 2097152).unwrap();
        assert_eq!(registry.validate_kernel_cache_mutation(block), Ok(()));
        let fence = registry.reserve_fence(alloc::vec![frame]).unwrap();
        for phase in 0..3 {
            if phase == 1 {
                registry.activate_fence_after_actual_scan(&fence).unwrap();
            }
            if phase == 2 {
                registry.quarantine_fence(&fence).unwrap();
            }
            assert_eq!(
                registry.validate_kernel_cache_mutation(block),
                Err(Error::Conflict)
            );
            assert_eq!(
                registry.validate_kernel_cache_mutation(Span::checked(0x400000, 2097152).unwrap()),
                Ok(())
            );
        }
    }
    #[test]
    fn one_guard_page_excludes_an_overlapping_two_megabyte_descriptor() {
        let mut r = Registry::new();
        r.reserve_fence(alloc::vec![Span::checked(0x201000, 4096).unwrap()])
            .unwrap();
        let block = PublicationKey {
            len: 2097152,
            va: 0x200000,
            ..key()
        };
        assert_eq!(
            r.prepare_writer(block, Some(Span::checked(0x200000, 2097152).unwrap())),
            Err(Error::Conflict)
        );
        assert!(
            r.prepare_writer(block, Some(Span::checked(0x400000, 2097152).unwrap()))
                .is_ok()
        );
    }
    #[test]
    fn invalid_and_stale_stage_cannot_release_another_reservation() {
        let mut r = Registry::new();
        let token = r.reserve_exec(key(), span()).unwrap();
        let fake = ExecToken {
            nonce: token.nonce + 1,
            key: token.key,
            span: token.span,
        };
        assert_eq!(r.abort_exec_known(fake), Err(Error::Stale));
        assert!(matches!(
            r.reserve_fence(alloc::vec![span()]),
            Err(Error::Conflict)
        ));
        r.abort_exec_known(token).unwrap();
        assert!(Span::checked(u64::MAX - 4095, 4096).is_none());
        assert!(matches!(
            r.reserve_exec(
                PublicationKey {
                    root_generation: 0,
                    ..key()
                },
                span()
            ),
            Err(ExecReserveError::Invalid)
        ));
    }
    #[test]
    fn mutation_zero_cancels_only_its_writer_and_unknown_keeps_exclusion() {
        let mut registry = Registry::new();
        let writer = registry.prepare_writer(key(), Some(span())).unwrap();
        registry.cancel_writer_known(writer).unwrap();
        assert!(registry.reserve_fence(alloc::vec![span()]).is_ok());
        let mut registry = Registry::new();
        let writer = registry.prepare_writer(key(), Some(span())).unwrap();
        drop(writer); // unknown caller unlocks without claiming descriptor/TLBI terminal
        assert!(matches!(
            registry.reserve_fence(alloc::vec![span()]),
            Err(Error::Conflict)
        ));
    }

    #[test]
    fn overlapping_fence_inputs_are_mutation_zero_and_adjacent_spans_are_canonical() {
        let mut registry = Registry::new();
        for spans in [
            alloc::vec![span(), span()],
            alloc::vec![
                Span::checked(0x200000, 2097152).unwrap(),
                Span::checked(0x201000, 4096).unwrap()
            ],
        ] {
            assert!(matches!(registry.reserve_fence(spans), Err(Error::Invalid)));
            assert!(registry.fences.is_empty());
            assert_eq!(registry.next_nonce, 1);
        }
        registry
            .reserve_fence(alloc::vec![Span::checked(0x121000, 4096).unwrap(), span(),])
            .unwrap();
        assert_eq!(
            registry.fences[0].spans,
            alloc::vec![span(), Span::checked(0x121000, 4096).unwrap(),]
        );
    }

    #[test]
    fn staged_writer_reuses_prefix_capacity_and_nonce_at_full_stage_limit() {
        let mut registry = Registry::new();
        let mut tokens = Vec::new();
        for ordinal in 0..EXEC_STAGING_ROWS_LIMIT as u64 {
            let key = PublicationKey {
                va: 0x400000 + ordinal * 4096,
                ..key()
            };
            let span = Span::checked(0x10000000 + ordinal * 4096, 4096).unwrap();
            tokens.push(registry.reserve_exec(key, span).unwrap());
        }
        assert!(matches!(
            registry.reserve_exec(
                PublicationKey {
                    va: 0x6000_0000,
                    ..key()
                },
                span(),
            ),
            Err(ExecReserveError::StagingLimit)
        ));
        let capacity = registry.published.capacity();
        registry.next_nonce = u64::MAX;
        for token in &tokens {
            let writer = registry
                .prepare_writer(token.key, Some(token.span))
                .unwrap();
            assert!(!writer.owns_stage);
            registry.complete_writer_known(writer);
        }
        assert_eq!(registry.staged.len(), EXEC_STAGING_ROWS_LIMIT);
        assert_eq!(registry.published.len(), EXEC_STAGING_ROWS_LIMIT);
        assert_eq!(registry.published.capacity(), capacity);
        assert_eq!(registry.next_nonce, u64::MAX);
        for token in &tokens {
            let nx = registry.prepare_writer(token.key, None).unwrap();
            registry.complete_writer_known(nx);
        }
        for token in tokens {
            registry.abort_exec_known(token).unwrap();
        }
        assert_eq!(registry.staged.len(), 0);
        assert_eq!(registry.published.len(), 0);
    }

    #[cfg(feature = "aarch64-large-user-images")]
    #[test]
    fn large_image_fork_reserves_all_child_text_with_two_live_programs() {
        let mut registry = Registry::new();
        let mut staged = Vec::new();
        for (root, pages) in [(1, 46_029), (2, 57_604), (3, 57_604)] {
            for index in 0..pages {
                let page = PublicationKey {
                    root: root * 4096,
                    va: 0x31000_0000 + index * 4096,
                    ..key()
                };
                let physical = Span::checked(0x8000_0000 + index * 4096, 4096).unwrap();
                let token = registry.reserve_exec(page, physical).unwrap();
                if root == 3 {
                    staged.push(token);
                } else {
                    let writer = registry.prepare_writer(page, Some(physical)).unwrap();
                    registry.complete_writer_known(writer);
                    registry.abort_exec_known(token).unwrap();
                }
            }
        }
        assert_eq!(registry.exec_row_counts(), (103_633, 57_604));
        for token in staged {
            registry.abort_exec_known(token).unwrap();
        }
        assert_eq!(registry.exec_row_counts(), (103_633, 0));
    }

    #[test]
    fn compact_publications_preserve_physical_ranges_for_both_granules() {
        assert_eq!(indexed_exec_rows::PUBLISHED_BYTES, 32);
        assert_eq!(indexed_exec_rows::STAGED_BYTES, 40);
        for len in [4096, 2 * 1024 * 1024] {
            let mut registry = Registry::new();
            let key = PublicationKey { len, ..key() };
            let physical = Span::checked(0x40000000, len).unwrap();
            let token = registry.reserve_exec(key, physical).unwrap();
            assert_eq!(registry.staged.row(0).span(), physical);
            let writer = registry.prepare_writer(key, Some(physical)).unwrap();
            registry.complete_writer_known(writer);
            assert_eq!(registry.published.row(0).span(), physical);
            assert_eq!(registry.abort_exec_known(token), Ok(()));
            assert_eq!(registry.exec_row_counts(), (1, 0));
        }
    }

    #[test]
    fn execute_row_index_matches_dense_order_for_collisions_duplicates_and_moved_tails() {
        let mut indexed = ExecRows::new();
        let mut expected = Vec::new();
        indexed.reserve_slots(4096).unwrap();
        for i in 0..4096_u64 {
            let key = PublicationKey {
                root: key().root + ((i / 17) % 4) * 4096,
                root_generation: 1 + (i / 11) % 3,
                va: key().va + (i % 91) * 4096,
                ..key()
            };
            let row = ExecRow {
                key,
                physical_start: span().start,
                nonce: i + 1,
            };
            indexed.push_reserved(row);
            expected.push(row);
        }
        while !expected.is_empty() {
            let pos = expected.len().wrapping_mul(113) / 211;
            let row = expected[pos];
            assert_eq!(
                indexed.position(row.key, |_| true),
                expected.iter().position(|r| r.key == row.key)
            );
            assert_eq!(
                indexed.position(row.key, |r| r.nonce == row.nonce),
                Some(pos)
            );
            indexed.swap_remove(pos);
            expected.swap_remove(pos);
            assert_eq!(indexed.position(row.key, |r| r.nonce == row.nonce), None);
        }
        assert_eq!(indexed.len(), 0);
    }

    #[test]
    fn one_compiler_can_publish_the_code_ranges_of_both_pinned_shared_libraries() {
        let mut registry = Registry::new();
        // ELF PT_LOAD executable ranges in the pinned AArch64 GNU rustc and LLVM.
        for (start, pages) in [(0x3331_ac000, 12_940), (0x33ac_9c000, 14_570)] {
            for i in 0..pages {
                let page = PublicationKey {
                    va: start + i * 4096,
                    ..key()
                };
                let physical = Span::checked(page.va - 0x2_0000_0000, 4096).unwrap();
                let token = registry.reserve_exec(page, physical).unwrap();
                let writer = registry.prepare_writer(page, Some(physical)).unwrap();
                registry.complete_writer_known(writer);
                registry.abort_exec_known(token).unwrap();
            }
        }
        assert_eq!(registry.exec_row_counts(), (27_510, 0));
        registry.next_nonce = u64::MAX;
        assert!(matches!(
            registry.reserve_exec(key(), span()),
            Err(ExecReserveError::NonceExhausted)
        ));
        assert_eq!(registry.exec_row_counts(), (27_510, 0));
    }

    #[cfg(feature = "aarch64-large-user-images")]
    #[test]
    fn large_fork_uses_spare_staging_storage_without_revoking_pending_credits() {
        let mut registry = Registry::new();
        // A prior fork left its staging store allocated. The new fork
        // starts with the old published quota full and one outstanding grant.
        registry
            .staged
            .reserve_slots(EXEC_STAGING_ROWS_LIMIT)
            .unwrap();
        registry
            .published
            .reserve_slots(BASE_PUBLICATION_ROWS)
            .unwrap();
        for n in 0..BASE_PUBLICATION_ROWS {
            registry.published.push_reserved(ExecRow {
                key: PublicationKey {
                    va: key().va + n as u64 * 4096,
                    ..key()
                },
                physical_start: span().start,
                nonce: (),
            });
        }
        let fresh = |n: usize| PublicationKey {
            va: key().va + (BASE_PUBLICATION_ROWS + n) as u64 * 4096,
            ..key()
        };
        let first = registry.reserve_exec(fresh(0), span()).unwrap();
        let second = registry.prepare_writer(fresh(1), Some(span())).unwrap();
        let storage = registry.published.capacity() * indexed_exec_rows::PUBLISHED_BYTES
            + registry.staged.capacity() * indexed_exec_rows::STAGED_BYTES;
        assert!(storage <= EXEC_ROW_STORAGE_LIMIT);
        registry.complete_writer_known(second);
        let writer = registry.prepare_writer(fresh(0), Some(span())).unwrap();
        registry.complete_writer_known(writer);
        registry.abort_exec_known(first).unwrap();
        assert_eq!(registry.exec_row_counts(), (BASE_PUBLICATION_ROWS + 2, 0));
    }

    #[cfg(feature = "aarch64-large-user-images")]
    #[test]
    fn retained_publication_chunks_return_to_a_growing_staging_store() {
        let mut registry = Registry::new();
        registry
            .published
            .reserve_slots(EXEC_PUBLICATION_ROWS_LIMIT)
            .unwrap();
        let mut tokens = Vec::new();
        for n in 0..=CHUNK_ENTRIES {
            let mapping = PublicationKey {
                va: key().va + n as u64 * 4096,
                ..key()
            };
            tokens.push((mapping, registry.reserve_exec(mapping, span()).unwrap()));
        }
        assert!(registry.published.capacity() < EXEC_PUBLICATION_ROWS_LIMIT);
        for (mapping, token) in tokens {
            let writer = registry.prepare_writer(mapping, Some(span())).unwrap();
            registry.complete_writer_known(writer);
            registry.abort_exec_known(token).unwrap();
        }
        assert_eq!(registry.exec_row_counts(), (CHUNK_ENTRIES + 1, 0));
    }

    #[test]
    fn pending_exec_credit_survives_at_the_combined_publication_limit() {
        let mut registry = Registry::new();
        let occupied = EXEC_PUBLICATION_ROWS_LIMIT - 1;
        registry.published.reserve_slots(occupied).unwrap();
        for ordinal in 0..occupied as u64 {
            registry.published.push_reserved(ExecRow {
                key: PublicationKey {
                    va: key().va + ordinal * 4096,
                    ..key()
                },
                physical_start: span().start + ordinal * 4096,
                nonce: (),
            });
        }
        registry.next_nonce = occupied as u64 + 1;
        let last = PublicationKey {
            va: key().va + occupied as u64 * 4096,
            ..key()
        };
        let extra = PublicationKey {
            va: last.va + 4096,
            ..last
        };
        let token = registry.reserve_exec(last, span()).unwrap();
        assert!(matches!(
            registry.reserve_exec(extra, span()),
            Err(ExecReserveError::PublicationLimit)
        ));
        assert!(matches!(
            registry.prepare_writer(extra, Some(span())),
            Err(Error::Capacity)
        ));
        let writer = registry.prepare_writer(last, Some(span())).unwrap();
        registry.complete_writer_known(writer);
        registry.abort_exec_known(token).unwrap();
        assert_eq!(registry.published.len(), EXEC_PUBLICATION_ROWS_LIMIT);
        assert!(registry.published.iter().any(|row| row.key == last));
    }

    #[test]
    fn second_leaf_and_rx_rollback_consume_only_prefix_reservations() {
        let mut registry = Registry::new();
        let second = PublicationKey {
            va: key().va + 4096,
            ..key()
        };
        let original = registry.reserve_exec(key(), span()).unwrap();
        let replacement_span = Span::checked(0x200000, 4096).unwrap();
        let replacement = registry.reserve_exec(key(), replacement_span).unwrap();
        let second_token = registry.reserve_exec(second, span()).unwrap();
        let capacities = (registry.staged.capacity(), registry.published.capacity());
        registry.next_nonce = u64::MAX;
        for (key, after) in [
            (key(), Some(replacement_span)),
            (second, Some(span())),
            (second, None),
            (key(), Some(span())),
        ] {
            let writer = registry.prepare_writer(key, after).unwrap();
            registry.complete_writer_known(writer);
            assert_eq!(
                (registry.staged.capacity(), registry.published.capacity()),
                capacities
            );
            assert_eq!(registry.next_nonce, u64::MAX);
        }
        for token in [original, replacement, second_token] {
            registry.abort_exec_known(token).unwrap();
        }
        assert_eq!(registry.published.len(), 1);
        assert_eq!(registry.published.row(0).span(), span());
    }

    #[test]
    fn root_retirement_needs_exact_generation_and_retains_unknown_rows() {
        let mut registry = Registry::new();
        let writer = registry.prepare_writer(key(), Some(span())).unwrap();
        registry.complete_writer_known(writer);
        assert!(matches!(
            registry.prepare_root_retirement(key().root, 4),
            Err(Error::Conflict)
        ));
        let token = registry.prepare_root_retirement(key().root, 3).unwrap();
        assert!(matches!(
            registry.reserve_exec(key(), span()),
            Err(ExecReserveError::RetiringRoot)
        ));
        assert_eq!(
            registry.prepare_writer(key(), Some(span())),
            Err(Error::Conflict)
        );
        let fake = RootRetirementToken {
            row: RootRetirementRow {
                generation: 4,
                ..token.row
            },
        };
        assert_eq!(
            registry.complete_root_retirement_known(fake, key().root, 4),
            Err(Error::Stale)
        );
        assert!(matches!(
            registry.reserve_fence(alloc::vec![span()]),
            Err(Error::Conflict)
        ));
        registry
            .complete_root_retirement_known(token, key().root, 3)
            .unwrap();
        assert!(registry.reserve_fence(alloc::vec![span()]).is_ok());

        let mut registry = Registry::new();
        let writer = registry.prepare_writer(key(), Some(span())).unwrap();
        registry.complete_writer_known(writer);
        let token = registry.prepare_root_retirement(key().root, 3).unwrap();
        registry
            .cancel_root_retirement_before_effects(token)
            .unwrap();
        assert!(registry.prepare_writer(key(), Some(span())).is_ok());
    }
}
