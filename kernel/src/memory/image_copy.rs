//! Bounded, immutable input and exact page spans for initial-image copying.
//!
//! This core grants no authority. The architecture adapter retains image phase,
//! MappingLease, allocator identity and resource custody through every write.

use alloc::vec::Vec;

pub(crate) const MAX_IMAGE_COPY_BYTES: usize = 64 * 1024;

#[cfg(any(test, kagiroi_linux_personality_active))]
/// File-map inputs already captured from the owning service. Bound the total
/// allocation retained for future faults, including captures held by forks.
/// Over budget, the existing eager mapping still consumes the caller's pages.
const RETAINED_MAPPING_LIMIT: usize = 16 * 1024 * 1024;
static RETAINED_MAPPING_BYTES: core::sync::atomic::AtomicUsize =
    core::sync::atomic::AtomicUsize::new(0);

#[derive(Debug)]
struct SnapshotCharge(usize);

impl SnapshotCharge {
    #[cfg(any(test, kagiroi_linux_personality_active))]
    fn acquire(bytes: usize) -> Option<Self> {
        use core::sync::atomic::Ordering::Relaxed;
        RETAINED_MAPPING_BYTES
            .fetch_update(Relaxed, Relaxed, |current| {
                current
                    .checked_add(bytes)
                    .filter(|&next| next <= RETAINED_MAPPING_LIMIT)
            })
            .ok()?;
        Some(Self(bytes))
    }
}

impl Drop for SnapshotCharge {
    fn drop(&mut self) {
        RETAINED_MAPPING_BYTES.fetch_sub(self.0, core::sync::atomic::Ordering::Relaxed);
    }
}

#[derive(Debug)]
struct RetainedBytes {
    pages: CapturedPages,
    _charge: SnapshotCharge,
    fork_private: bool,
}

#[derive(Clone, Debug)]
pub(crate) struct SnapshotSource(alloc::sync::Arc<RetainedBytes>);

#[cfg(any(test, kagiroi_linux_personality_active))]
/// An exclusively writable block during fork. Only sealing consumes the owner
/// and exposes an immutable SnapshotSource to a child's mappings.
#[cfg(any(test, target_arch = "aarch64"))]
pub(crate) struct ForkSnapshotBlock {
    source: SnapshotSource,
}

#[cfg(any(test, kagiroi_linux_personality_active))]
impl ForkSnapshotBlock {
    pub(crate) const BYTES: usize = MAX_IMAGE_COPY_BYTES;

    pub(crate) fn try_new() -> Option<Self> {
        let pages = CapturedPages::capture(Self::BYTES, |_, count| {
            let mut bytes = Vec::new();
            bytes
                .try_reserve_exact(count)
                .map_err(|_| -abi::errno::ENOMEM)?;
            bytes.resize(count, 0);
            Ok(bytes)
        })
        .ok()?;
        match MappingSnapshot::new(pages) {
            MappingSnapshot::Retained(mut source) => {
                alloc::sync::Arc::get_mut(&mut source.0)?.fork_private = true;
                Some(Self { source })
            }
            MappingSnapshot::Eager(_) => None,
        }
    }

    pub(crate) fn write_page(&mut self, offset: usize, bytes: &[u8]) {
        assert_eq!(bytes.len(), 4096);
        assert_eq!(offset % 4096, 0);
        let retained =
            alloc::sync::Arc::get_mut(&mut self.source.0).expect("unpublished fork block");
        let pages = &mut retained.pages;
        let start = offset % pages.stride;
        pages.chunks[offset / pages.stride][start..start + bytes.len()].copy_from_slice(bytes);
    }

    pub(crate) fn seal(self) -> SnapshotSource {
        self.source
    }
}

impl PartialEq for SnapshotSource {
    fn eq(&self, rhs: &Self) -> bool {
        alloc::sync::Arc::ptr_eq(&self.0, &rhs.0)
    }
}
impl Eq for SnapshotSource {}

impl SnapshotSource {
    pub(crate) fn is_fork_private(&self) -> bool {
        self.0.fork_private
    }

    /// A requested range must fit one initialized chunk even when the VMA is
    /// larger. In particular a speculative multi-page read may not cross it.
    pub(crate) fn range(&self, offset: usize, len: usize) -> Option<&[u8]> {
        let bytes = &self.0.pages;
        let end = offset.checked_add(len)?;
        if end > bytes.len {
            return None;
        }
        let first = offset % bytes.stride;
        bytes
            .chunks
            .get(offset / bytes.stride)?
            .get(first..first.checked_add(len)?)
    }
}

#[cfg(any(test, kagiroi_linux_personality_active))]
#[derive(Debug, Eq, PartialEq)]
pub(crate) enum MappingSnapshot {
    Eager(CapturedPages),
    Retained(SnapshotSource),
}

#[cfg(any(test, kagiroi_linux_personality_active))]
impl MappingSnapshot {
    pub(crate) fn new(pages: CapturedPages) -> Self {
        let retained = pages
            .chunks
            .capacity()
            .checked_mul(core::mem::size_of::<Vec<u8>>())
            .and_then(|meta| {
                meta.checked_add(
                    core::mem::size_of::<RetainedBytes>() + 2 * core::mem::size_of::<usize>(),
                )
            })
            .and_then(|meta| {
                pages
                    .chunks
                    .iter()
                    .try_fold(meta, |n, v| n.checked_add(v.capacity()))
            })
            .and_then(SnapshotCharge::acquire);
        let Some(charge) = retained else {
            return Self::Eager(pages);
        };
        let empty = CapturedPages {
            chunks: Vec::new(),
            stride: pages.stride,
            len: pages.len,
        };
        let Ok(mut owner) = alloc::sync::Arc::try_new(RetainedBytes {
            pages: empty,
            _charge: charge,
            fork_private: false,
        }) else {
            return Self::Eager(pages);
        };
        alloc::sync::Arc::get_mut(&mut owner)
            .expect("unshared captured mapping")
            .pages = pages;
        Self::Retained(SnapshotSource(owner))
    }

    #[cfg(test)]
    pub(crate) fn pages(&self) -> &CapturedPages {
        match self {
            Self::Eager(pages) => pages,
            Self::Retained(source) => &source.0.pages,
        }
    }

    #[cfg(test)]
    pub(crate) fn source(&self) -> Option<&SnapshotSource> {
        match self {
            Self::Eager(_) => None,
            Self::Retained(source) => Some(source),
        }
    }

    #[cfg(test)]
    pub(crate) fn len(&self) -> usize {
        self.pages().len()
    }
}

/// Kernel-owned bytes of a private file mapping. Keep each successful copy
/// in its original allocation and expose page slices during frame population.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct CapturedPages {
    chunks: Vec<Vec<u8>>,
    stride: usize,
    len: usize,
}

impl CapturedPages {
    #[cfg(any(test, kagiroi_linux_personality_active))]
    pub(crate) fn capture(
        len: usize,
        mut copy: impl FnMut(usize, usize) -> Result<Vec<u8>, isize>,
    ) -> Result<Self, isize> {
        const PAGE: usize = 4096;
        if len == 0 {
            return Err(-abi::errno::EINVAL);
        }
        let mut capture = |stride: usize| {
            let mut chunks = Vec::new();
            chunks
                .try_reserve_exact(len.div_ceil(stride))
                .map_err(|_| -abi::errno::ENOMEM)?;
            for offset in (0..len).step_by(stride) {
                let count = stride.min(len - offset);
                let bytes = copy(offset, count)?;
                if bytes.len() != count {
                    return Err(-abi::errno::EINVAL);
                }
                chunks.push(bytes);
            }
            Ok(Self {
                chunks,
                stride,
                len,
            })
        };
        if len <= PAGE {
            return capture(PAGE);
        }
        // A refused large allocation must not make a previously supported
        // mapping fail. Failed attempts publish no bytes or descriptors.
        match capture(MAX_IMAGE_COPY_BYTES) {
            Err(e) if e == -abi::errno::ENOMEM => capture(PAGE),
            result => result,
        }
    }

    #[cfg(test)]
    pub(crate) fn len(&self) -> usize {
        self.len
    }

    #[cfg(test)]
    pub(crate) fn page(&self, index: usize) -> &[u8] {
        let pages_per_chunk = self.stride / 4096;
        let chunk = &self.chunks[index / pages_per_chunk];
        let at = index % pages_per_chunk * 4096;
        &chunk[at..(at + 4096).min(chunk.len())]
    }
}

/// Initial contents for an exclusively owned, unpublished 4 KiB user data frame.
/// Validate the file prefix before allocating the frame. Initializing it afterward
/// cannot fail and defines every byte, including the tail of a partial file page.
pub(crate) struct UserPageContents<'a>(&'a [u8]);

impl<'a> UserPageContents<'a> {
    pub(crate) fn from_prefix(bytes: &'a [u8]) -> Option<Self> {
        (bytes.len() <= 4096).then_some(Self(bytes))
    }

    pub(crate) fn initialize(self, page: &mut [core::mem::MaybeUninit<u8>; 4096]) {
        let (prefix, rest) = page.split_at_mut(self.0.len());
        prefix.write_copy_of_slice(self.0);
        rest.fill(core::mem::MaybeUninit::new(0));
    }
}

#[cfg(any(test, kagiroi_linux_personality_active))]
/// Inspect only the caller's initialized ordinary RAM slice. This predicate
/// grants no authority and performs neither volatile reads nor zeroing.
pub(crate) fn page_bytes_are_all_zero(page: &[u8]) -> bool {
    // Keep an early exit for dirty data, then let full cache lines reduce
    // several words before branching. No aligned reference or over-read is required.
    if page
        .first_chunk::<8>()
        .is_some_and(|word| u64::from_ne_bytes(*word) != 0)
    {
        return false;
    }
    let (lines, tail) = page.as_chunks::<64>();
    for line in lines {
        let mut bits = 0u64;
        for word in line.as_chunks::<8>().0 {
            bits |= u64::from_ne_bytes(*word);
        }
        if bits != 0 {
            return false;
        }
    }
    let (words, bytes) = tail.as_chunks::<8>();
    words.iter().all(|word| u64::from_ne_bytes(*word) == 0) && bytes.iter().all(|byte| *byte == 0)
}

#[cfg(any(test, kagiroi_linux_personality_active))]
/// The caller already holds the source and page ranges. Keep the complete file
/// prefix comparison and inspect the remaining page bytes with the same zero
/// predicate used for anonymous fork pages.
pub(crate) fn page_bytes_differs_from_file(page: &[u8], file: &[u8]) -> bool {
    !bytes_equal_by_lines(&page[..file.len()], file)
        || !page_bytes_are_all_zero(&page[file.len()..])
}

#[cfg(any(test, kagiroi_linux_personality_active))]
/// Equal-length byte equality that reduces one cache line of both inputs
/// before branching, like the zero predicate above. No aligned reference or
/// over-read is required.
fn bytes_equal_by_lines(left: &[u8], right: &[u8]) -> bool {
    if left.len() != right.len() {
        return false;
    }
    let (left_lines, left_tail) = left.as_chunks::<64>();
    let (right_lines, right_tail) = right.as_chunks::<64>();
    for (left_line, right_line) in left_lines.iter().zip(right_lines) {
        let mut bits = 0u64;
        for (a, b) in left_line
            .as_chunks::<8>()
            .0
            .iter()
            .zip(right_line.as_chunks::<8>().0)
        {
            bits |= u64::from_ne_bytes(*a) ^ u64::from_ne_bytes(*b);
        }
        if bits != 0 {
            return false;
        }
    }
    left_tail == right_tail
}

/// The caller selects all dependency rows for the exact target page. Reject
/// any duplicate, including an additional row with contradictory authority.
pub(crate) fn unique_image_copy_dependency_matches<T>(
    mut dependencies: impl Iterator<Item = T>,
    matches: impl FnOnce(T) -> bool,
) -> bool {
    let Some(dependency) = dependencies.next() else {
        return false;
    };
    dependencies.next().is_none() && matches(dependency)
}

/// References into the caller's locked, immutable dependency inventory. This
/// view cannot authorize writes: each validation still checks live authority.
pub(crate) struct ImageCopyDependenciesV1<'a, T> {
    pages: [Option<&'a T>; MAX_IMAGE_COPY_BYTES / 4096 + 1],
    page_count: usize,
}

impl<T> ImageCopyDependenciesV1<'_, T> {
    pub(crate) fn matches(&self, matches: impl Fn(usize, &T) -> bool) -> bool {
        self.pages[..self.page_count]
            .iter()
            .enumerate()
            .all(|(index, page)| page.is_some_and(|page| matches(index, page)))
    }
}

/// Select every exact pid/VA row once while the caller keeps its registry guard
/// alive through the entire copy. Reject missing and duplicate rows regardless
/// of their authority. The keys must remain immutable under that same guard;
/// resource/pin observations must be rechecked through `matches` at every phase.
pub(crate) fn select_image_copy_dependencies<'a, T: 'a>(
    first_page: u64,
    page_count: usize,
    pid: u32,
    dependencies: impl Iterator<Item = &'a T>,
    key: impl Fn(&T) -> (u32, u64),
) -> Option<ImageCopyDependenciesV1<'a, T>> {
    if page_count == 0
        || page_count > MAX_IMAGE_COPY_BYTES / 4096 + 1
        || first_page & 4095 != 0
        || first_page
            .checked_add((page_count - 1) as u64 * 4096)
            .is_none()
    {
        return None;
    }
    let mut pages = [None; MAX_IMAGE_COPY_BYTES / 4096 + 1];
    if page_count == 1 {
        let mut exact = dependencies.filter(|dependency| key(dependency) == (pid, first_page));
        pages[0] = Some(exact.next()?);
        return exact
            .next()
            .is_none()
            .then_some(ImageCopyDependenciesV1 { pages, page_count });
    }
    let required = (1u32 << page_count) - 1;
    let mut seen = 0u32;
    for dependency in dependencies {
        let (dependency_pid, va) = key(dependency);
        if dependency_pid != pid {
            continue;
        }
        let Some(offset) = va.checked_sub(first_page) else {
            continue;
        };
        if offset & 4095 != 0 || offset / 4096 >= page_count as u64 {
            continue;
        }
        let index = (offset / 4096) as usize;
        let bit = 1u32 << index;
        if seen & bit != 0 {
            return None;
        }
        pages[index] = Some(dependency);
        seen |= bit;
        // Do not finish early: a later row can duplicate an already seen key.
    }
    (seen == required).then_some(ImageCopyDependenciesV1 { pages, page_count })
}

/// Expected identity comes from the retained image owner. These observations
/// alone grant no authority; the registry and address pins must remain held.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct ImageCopyContextV1 {
    pub(crate) pid: u32,
    pub(crate) root: u64,
    pub(crate) address_revision: u64,
    pub(crate) creator_pid: u32,
}

impl ImageCopyContextV1 {
    pub(crate) fn matches_creation_observation(
        self,
        current_identity: Option<(u32, u64, u64)>,
        proc_root: u64,
        creation_phase: u8,
        creation_root: u64,
        creation_creator: u32,
    ) -> bool {
        abi::proc::exact_pid_identity_is_valid_v1(self.pid)
            && abi::proc::exact_pid_identity_is_valid_v1(self.creator_pid)
            && self.pid != self.creator_pid
            && self.root != 0
            && self.address_revision != 0
            && current_identity == Some((self.pid, self.root, self.address_revision))
            && proc_root == self.root
            && creation_root == self.root
            && creation_creator == self.creator_pid
            && creation_phase == abi::proc::ENV_CREATION_PHASE_CREATING
        // Entry and stack are intentionally not prerequisites for copying:
        // a newly registered image has both zero until loading completes.
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum ImageCopyErrorV1 {
    InvalidRange,
    AllocationFailed,
    SourceUnavailable,
    RejectedBeforeWrite,
    InvalidatedAfterWrite,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct ImageCopyPageSpanV1 {
    pub(crate) page: u64,
    pub(crate) offset: usize,
    pub(crate) source_offset: usize,
    pub(crate) len: usize,
}

pub(crate) struct ImageCopyInputV1 {
    destination: u64,
    bytes: Vec<u8>,
}

impl ImageCopyInputV1 {
    pub(crate) fn capture(
        destination: u64,
        source: u64,
        len: usize,
        read: impl FnOnce(u64, &mut [u8]) -> Result<(), ()>,
    ) -> Result<Self, ImageCopyErrorV1> {
        if len == 0
            || len > MAX_IMAGE_COPY_BYTES
            || destination == 0
            || source == 0
            || destination.checked_add(len as u64).is_none()
            || source.checked_add(len as u64).is_none()
        {
            return Err(ImageCopyErrorV1::InvalidRange);
        }
        let mut bytes = Vec::new();
        bytes
            .try_reserve_exact(len)
            .map_err(|_| ImageCopyErrorV1::AllocationFailed)?;
        bytes.resize(len, 0);
        read(source, &mut bytes).map_err(|_| ImageCopyErrorV1::SourceUnavailable)?;
        Ok(Self { destination, bytes })
    }

    pub(crate) const fn destination(&self) -> u64 {
        self.destination
    }

    pub(crate) fn len(&self) -> usize {
        self.bytes.len()
    }

    pub(crate) fn pages(&self) -> impl Iterator<Item = ImageCopyPageSpanV1> + '_ {
        let mut consumed = 0;
        core::iter::from_fn(move || {
            if consumed == self.len() {
                return None;
            }
            let address = self.destination + consumed as u64;
            let offset = (address & 4095) as usize;
            let len = (4096 - offset).min(self.len() - consumed);
            let span = ImageCopyPageSpanV1 {
                page: address & !4095,
                offset,
                source_offset: consumed,
                len,
            };
            consumed += len;
            Some(span)
        })
    }

    /// `write` must complete the entire span under retained, no-fault custody.
    /// The adapter must fail-stop/quarantine InvalidatedAfterWrite; it cannot
    /// expose it as an ordinary zero-effect error or authorize a retry.
    pub(crate) fn copy_with(
        &self,
        mut validate: impl FnMut() -> bool,
        mut write: impl FnMut(ImageCopyPageSpanV1, &[u8]),
    ) -> Result<usize, ImageCopyErrorV1> {
        if !validate() {
            return Err(ImageCopyErrorV1::RejectedBeforeWrite);
        }
        for span in self.pages() {
            write(
                span,
                &self.bytes[span.source_offset..span.source_offset + span.len],
            );
            if !validate() {
                return Err(ImageCopyErrorV1::InvalidatedAfterWrite);
            }
        }
        Ok(self.len())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::cell::Cell;

    #[test]
    fn over_budget_mapping_preserves_all_bytes_for_eager_population() {
        let mut bytes = Vec::with_capacity(RETAINED_MAPPING_LIMIT + 1);
        bytes.resize(4096, 0x61);
        let pages = CapturedPages {
            len: 4096,
            stride: 4096,
            chunks: alloc::vec![bytes],
        };
        let result = MappingSnapshot::new(pages);
        assert!(result.source().is_none());
        assert_eq!(result.len(), 4096);
        assert!(result.pages().page(0).iter().all(|&b| b == 0x61));
    }

    #[test]
    fn captured_mapping_retains_exact_pages_across_bulk_and_low_memory_reads() {
        let n = 2 * MAX_IMAGE_COPY_BYTES + 13;
        let input: Vec<u8> = (0..n).map(|i| (i % 251) as u8).collect();
        for fragmented in [false, true] {
            let mut calls = Vec::new();
            let pages = CapturedPages::capture(n, |offset, count| {
                calls.push((offset, count));
                if fragmented && offset == MAX_IMAGE_COPY_BYTES && count > 4096 {
                    return Err(-abi::errno::ENOMEM);
                }
                Ok(input[offset..offset + count].to_vec())
            })
            .unwrap();
            assert_eq!(pages.len(), n);
            for (index, part) in input.chunks(4096).enumerate() {
                assert_eq!(pages.page(index), part);
            }
            assert_eq!(
                calls.len(),
                if fragmented { 2 + n.div_ceil(4096) } else { 3 }
            );
        }
        let mut calls = 0;
        assert_eq!(
            CapturedPages::capture(n, |offset, count| {
                calls += 1;
                if offset != 0 {
                    return Err(-abi::errno::EFAULT);
                }
                Ok(alloc::vec![0;count])
            }),
            Err(-abi::errno::EFAULT)
        );
        assert_eq!(calls, 2);
        assert_eq!(
            CapturedPages::capture(0, |_, _| unreachable!()),
            Err(-abi::errno::EINVAL)
        );
    }

    #[test]
    fn fresh_user_frame_overwrites_dirty_storage_and_zeroes_exactly_the_file_tail() {
        use core::mem::MaybeUninit;
        let input = core::array::from_fn::<u8, 4096, _>(|i| (i % 251 + 1) as u8);
        for n in [0, 1, 7, 8, 63, 64, 4095, 4096] {
            let mut page = [MaybeUninit::new(0xa5); 4096];
            UserPageContents::from_prefix(&input[..n])
                .unwrap()
                .initialize(&mut page);
            // The sentinel initialized every byte before the in-place operation.
            let observed = page.map(|b| unsafe { b.assume_init() });
            assert_eq!(&observed[..n], &input[..n]);
            assert!(observed[n..].iter().all(|&byte| byte == 0));
        }
        assert!(UserPageContents::from_prefix(&[0; 4097]).is_none());
    }

    #[test]
    fn file_prefix_and_zero_tail_share_the_actual_word_predicate_without_reading_guards() {
        for start in 0..8 {
            for prefix in [0, 1, 7, 8, 9, 15, 16, 17, 127, 128, 129, 4095, 4096] {
                let file = alloc::vec![0x55; prefix];
                for tail in (0..8).chain([4096 - prefix]) {
                    let mut storage = alloc::vec![0x7f; start + prefix + tail + 8];
                    let page = &mut storage[start..start + prefix + tail];
                    page.fill(0);
                    page[..prefix].copy_from_slice(&file);
                    let oracle = |page: &[u8]| {
                        page[..prefix] != *file || page[prefix..].iter().any(|byte| *byte != 0)
                    };
                    assert!(!page_bytes_differs_from_file(page, &file));
                    if prefix != 0 {
                        page[prefix / 2] ^= 1;
                        assert_eq!(page_bytes_differs_from_file(page, &file), oracle(page));
                        page[prefix / 2] ^= 1;
                    }
                    for index in prefix..page.len() {
                        page[index] = 1 << (index % 8);
                        assert_eq!(page_bytes_differs_from_file(page, &file), oracle(page));
                        page[index] = 0;
                    }
                    assert!(!page_bytes_differs_from_file(page, &file));
                }
            }
        }
    }

    #[derive(Clone, Copy, Debug)]
    struct DependencyRow {
        pid: u32,
        page: u64,
        witness: u64,
    }

    fn dependency_window_reference(
        first_page: u64,
        page_count: usize,
        pid: u32,
        rows: &[DependencyRow],
    ) -> bool {
        (0..page_count).all(|index| {
            let page = first_page + index as u64 * 4096;
            unique_image_copy_dependency_matches(
                rows.iter().filter(|row| row.pid == pid && row.page == page),
                |row| row.witness == page ^ 0x55aa,
            )
        })
    }

    fn dependency_window_cost_match(
        first_page: u64,
        page_count: usize,
        pid: u32,
        rows: &[DependencyRow],
    ) -> bool {
        select_image_copy_dependencies(first_page, page_count, pid, rows.iter(), |row| {
            (row.pid, row.page)
        })
        .is_some_and(|selected| {
            selected.matches(|index, row| {
                let expected_page = first_page + index as u64 * 4096;
                row.page == expected_page && row.witness == expected_page ^ 0x55aa
            })
        })
    }

    fn window_rows(first_page: u64, count: usize, pid: u32) -> Vec<DependencyRow> {
        (0..count)
            .map(|index| {
                let page = first_page + index as u64 * 4096;
                DependencyRow {
                    pid,
                    page,
                    witness: page ^ 0x55aa,
                }
            })
            .collect()
    }

    fn assert_window_result(
        first_page: u64,
        count: usize,
        pid: u32,
        rows: &[DependencyRow],
        expected: bool,
    ) {
        assert_eq!(
            dependency_window_reference(first_page, count, pid, rows),
            expected
        );
        assert_eq!(
            dependency_window_cost_match(first_page, count, pid, rows),
            expected
        );
    }

    #[test]
    fn dependency_window_matches_reference_for_unordered_nonempty_normal_families() {
        for count in [1, 2, 16, 17] {
            for pid in [2, 0x1006] {
                for first in [0, 0x20_0000, (u64::MAX & !4095) - (count - 1) as u64 * 4096] {
                    let mut rows = window_rows(first, count, pid);
                    let foreign = DependencyRow {
                        pid: 0x2006,
                        page: first,
                        witness: 0,
                    };
                    rows.extend([foreign, foreign]);
                    rows.push(DependencyRow {
                        pid,
                        page: first + 1,
                        witness: 0,
                    });
                    if let Some(page) = first.checked_sub(4096) {
                        rows.push(DependencyRow {
                            pid,
                            page,
                            witness: 0,
                        });
                    }
                    if let Some(page) = first.checked_add(count as u64 * 4096) {
                        rows.push(DependencyRow {
                            pid,
                            page,
                            witness: 0,
                        });
                    }
                    for _ in 0..rows.len() {
                        assert_window_result(first, count, pid, &rows, true);
                        rows.rotate_left(1);
                    }
                    rows.reverse();
                    assert_window_result(first, count, pid, &rows, true);
                }
            }
        }
    }

    #[test]
    fn dependency_window_rejects_every_gap_wrong_identity_and_duplicate_order() {
        let first = 0x20_0000;
        let pid = 0x1006;
        for count in [1, 2, 16, 17] {
            let original = window_rows(first, count, pid);
            assert_window_result(first, count, pid, &[], false);
            for index in 0..count {
                let mut rows = original.clone();
                rows.remove(index);
                assert_window_result(first, count, pid, &rows, false);
                for field in 0..3 {
                    let mut rows = original.clone();
                    match field {
                        0 => rows[index].pid = 0x2006,
                        1 => rows[index].page += 1,
                        _ => rows[index].witness ^= 1,
                    }
                    assert_window_result(first, count, pid, &rows, false);
                }
                for contradictory in [false, true] {
                    let mut duplicate = original[index];
                    if contradictory {
                        duplicate.witness ^= 1;
                    }
                    for position in [0, index, original.len()] {
                        let mut rows = original.clone();
                        rows.insert(position, duplicate);
                        assert_window_result(first, count, pid, &rows, false);
                    }
                }
            }
        }
    }

    #[test]
    fn dependency_window_rejects_empty_oversized_unaligned_and_wrapped_geometry() {
        for (first, count) in [
            (0, 0),
            (0, 18),
            (0, 32),
            (0, 33),
            (0, usize::MAX),
            (1, 1),
            (u64::MAX & !4095, 2),
        ] {
            assert!(
                select_image_copy_dependencies::<DependencyRow>(
                    first,
                    count,
                    2,
                    [].iter(),
                    |_| panic!("invalid window must not inspect rows"),
                )
                .is_none()
            );
        }
    }

    #[test]
    fn dependency_window_requires_selected_retained_page_to_match_the_exact_key() {
        let rows = window_rows(0x1000, 2, 2);
        let selected =
            select_image_copy_dependencies(0x1000, 2, 2, rows.iter(), |row| (row.pid, row.page))
                .unwrap();
        for retained in [
            alloc::vec![0x1000],
            alloc::vec![0x1000, 0x3000],
            alloc::vec![0x2000, 0x1000],
            alloc::vec![0x1000, 0x1000],
        ] {
            assert!(
                !selected.matches(|index, row| retained.get(index).copied() == Some(row.page),)
            );
        }
        assert!(selected.matches(|index, row| [0x1000, 0x2000][index] == row.page,));
    }

    #[test]
    fn dependency_inventory_rejects_missing_wrong_and_all_duplicate_rows() {
        for (rows, expected) in [
            (&[][..], false),
            (&[7][..], true),
            (&[8][..], false),
            (&[7, 7][..], false),
            (&[7, 8][..], false),
            (&[8, 7][..], false),
        ] {
            assert_eq!(
                unique_image_copy_dependency_matches(rows.iter(), |row| *row == 7),
                expected
            );
        }
    }

    #[test]
    fn wrong_identity_creator_root_or_phase_cannot_authorize_copy() {
        let context = ImageCopyContextV1 {
            pid: 0x1006,
            root: 0x1000,
            address_revision: 7,
            creator_pid: 1,
        };
        let identity = Some((context.pid, context.root, context.address_revision));
        for other in [
            None,
            Some((0x2006, 0x1000, 7)),
            Some((0x1006, 0x2000, 7)),
            Some((0x1006, 0x1000, 8)),
        ] {
            assert!(!context.matches_creation_observation(
                other,
                0x1000,
                abi::proc::ENV_CREATION_PHASE_CREATING,
                0x1000,
                1
            ));
        }
        for phase in 0..=u8::MAX {
            assert_eq!(
                context.matches_creation_observation(identity, 0x1000, phase, 0x1000, 1),
                phase == abi::proc::ENV_CREATION_PHASE_CREATING
            );
        }
        for (root, creation_root, creator) in [
            (0x2000, 0x1000, 1),
            (0x1000, 0x2000, 1),
            (0x1000, 0x1000, 0x1007),
        ] {
            assert!(!context.matches_creation_observation(
                identity,
                root,
                abi::proc::ENV_CREATION_PHASE_CREATING,
                creation_root,
                creator
            ));
        }
        for invalid in [
            ImageCopyContextV1 { pid: 0, ..context },
            ImageCopyContextV1 { pid: 6, ..context },
            ImageCopyContextV1 {
                pid: 0x1000_1006,
                ..context
            },
            ImageCopyContextV1 {
                pid: 0x1002,
                ..context
            },
            ImageCopyContextV1 { root: 0, ..context },
            ImageCopyContextV1 {
                address_revision: 0,
                ..context
            },
            ImageCopyContextV1 {
                creator_pid: 0,
                ..context
            },
            ImageCopyContextV1 {
                creator_pid: 7,
                ..context
            },
            ImageCopyContextV1 {
                creator_pid: context.pid,
                ..context
            },
        ] {
            assert!(!invalid.matches_creation_observation(
                Some((invalid.pid, invalid.root, invalid.address_revision)),
                invalid.root,
                abi::proc::ENV_CREATION_PHASE_CREATING,
                invalid.root,
                invalid.creator_pid
            ));
        }
    }

    #[test]
    fn every_destination_offset_copies_exact_bytes_and_preserves_surrounding_bytes() {
        for offset in 0..4096 {
            let source: Vec<u8> = (0..4097).map(|i| (i * 17 + 3) as u8).collect();
            let input =
                ImageCopyInputV1::capture(0x20_0000 + offset, 0x8000, source.len(), |_, out| {
                    out.copy_from_slice(&source);
                    Ok(())
                })
                .unwrap();
            let mut destination = alloc::vec![0xcd; 3 * 4096];
            let mut calls = 0;
            assert_eq!(
                input.copy_with(
                    || true,
                    |span, bytes| {
                        assert!(span.len > 0 && span.offset + span.len <= 4096);
                        let start = (span.page - 0x20_0000) as usize + span.offset;
                        destination[start..start + bytes.len()].copy_from_slice(bytes);
                        calls += 1;
                    }
                ),
                Ok(source.len())
            );
            let start = offset as usize;
            assert_eq!(&destination[start..start + source.len()], source.as_slice());
            assert!(destination[..start].iter().all(|b| *b == 0xcd));
            assert!(
                destination[start + source.len()..]
                    .iter()
                    .all(|b| *b == 0xcd)
            );
            assert_eq!(calls, 2);
        }
    }

    #[test]
    fn maximum_unaligned_input_has_seventeen_complete_spans_and_one_source_read() {
        let mut reads = 0;
        let input =
            ImageCopyInputV1::capture(0x20_0fff, 0x9000, MAX_IMAGE_COPY_BYTES, |src, out| {
                assert_eq!(src, 0x9000);
                reads += 1;
                out.fill(0x5a);
                Ok(())
            })
            .unwrap();
        assert_eq!(reads, 1);
        assert_eq!(input.destination(), 0x20_0fff);
        let spans: Vec<_> = input.pages().collect();
        assert_eq!(spans.len(), 17);
        assert_eq!(spans[0].len, 1);
        assert_eq!(spans[16].len, 4095);
        assert_eq!(
            spans.iter().map(|s| s.len).sum::<usize>(),
            MAX_IMAGE_COPY_BYTES
        );
    }

    #[test]
    fn invalid_bounds_never_read_source_and_copy_failure_is_preserved() {
        for (dst, src, len) in [
            (0, 1, 1),
            (1, 0, 1),
            (1, 1, 0),
            (1, 1, MAX_IMAGE_COPY_BYTES + 1),
            (u64::MAX, 1, 1),
            (1, u64::MAX, 1),
        ] {
            assert!(matches!(
                ImageCopyInputV1::capture(dst, src, len, |_, _| panic!("must not read")),
                Err(ImageCopyErrorV1::InvalidRange)
            ));
        }
        assert!(matches!(
            ImageCopyInputV1::capture(1, 1, 1, |_, _| Err(())),
            Err(ImageCopyErrorV1::SourceUnavailable)
        ));
    }

    #[test]
    fn pre_effect_rejection_writes_nothing() {
        let input = ImageCopyInputV1::capture(1, 1, 1, |_, out| {
            out[0] = 7;
            Ok(())
        })
        .unwrap();
        assert_eq!(
            input.copy_with(|| false, |_, _| panic!("must not write")),
            Err(ImageCopyErrorV1::RejectedBeforeWrite)
        );
    }

    #[test]
    fn invalidation_after_a_write_is_distinct_and_stops_later_spans() {
        let input = ImageCopyInputV1::capture(0x2fff, 1, 2, |_, out| {
            out.copy_from_slice(&[7, 8]);
            Ok(())
        })
        .unwrap();
        let valid = Cell::new(true);
        let mut writes = 0;
        let result = input.copy_with(
            || valid.get(),
            |span, bytes| {
                writes += 1;
                assert_eq!(span.source_offset, 0);
                assert_eq!(bytes, &[7]);
                valid.set(false);
            },
        );
        assert_eq!(result, Err(ImageCopyErrorV1::InvalidatedAfterWrite));
        assert_eq!(writes, 1);
    }
}
