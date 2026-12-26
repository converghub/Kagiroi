//! Pages of a file that programs map and write to directly. The Kernel lends
//! them to whoever holds a description of that file
//! (`SELF_OP_MAP_SHARED_V1`); reads and writes through the server see the same
//! bytes. Where the file is kept, and when what programs changed goes there,
//! is their owner's: a file of the private workspace or of `/tmp`
//! (`private_workspace::shared_file`), or one on the disk (`shared_backend`).
use abi::{errno::*, linux_workspace as wire};
#[cfg(test)]
use alloc::boxed::Box;
use alloc::vec::Vec;
use core::ops::Range;
use core::sync::atomic::{AtomicU8, Ordering::Relaxed};

const PAGE_BYTES: usize = 4096;

/// Whose files the pages are, as the Kernel is told: the private workspace of
/// this generation, or (`files`) the files of the programs without one.
pub(super) const fn scope(identity: wire::WorkspaceIdentity, files: bool) -> u64 {
    if files {
        identity.generation | wire::SHARED_BACKING_FILES
    } else {
        identity.generation
    }
}

struct Backing {
    #[cfg(all(target_os = "none", target_arch = "aarch64"))]
    scope: u64,
    key: usize,
}

impl Backing {
    fn create(scope: u64, inode: u64) -> Result<Self, isize> {
        #[cfg(all(target_os = "none", target_arch = "aarch64"))]
        let key = {
            let ret = crate::linux_forward::workspace_channel(
                wire::CREATE_SHARED_BACKING,
                scope as usize,
                inode as usize,
                0,
                0,
            );
            if ret <= 0 {
                return Err(if ret == 0 { -EIO } else { ret });
            }
            ret as usize
        };
        #[cfg(test)]
        let key = 1;
        #[cfg(not(all(target_os = "none", target_arch = "aarch64")))]
        let _ = (scope, inode);
        #[cfg(not(any(test, all(target_os = "none", target_arch = "aarch64"))))]
        return Err(-EOPNOTSUPP);
        #[cfg(any(test, all(target_os = "none", target_arch = "aarch64")))]
        {
            let _ = (scope, inode);
            Ok(Self {
                #[cfg(all(target_os = "none", target_arch = "aarch64"))]
                scope,
                key,
            })
        }
    }

    #[cfg(all(target_os = "none", target_arch = "aarch64"))]
    fn call(&self, op: u64, a: usize, b: usize) -> Result<usize, isize> {
        let ret = crate::linux_forward::workspace_channel(op, self.scope as usize, self.key, a, b);
        usize::try_from(ret).map_err(|_| ret)
    }

    fn quiesce(&self) -> Result<bool, isize> {
        #[cfg(all(target_os = "none", target_arch = "aarch64"))]
        {
            return self
                .call(wire::QUIESCE_SHARED_BACKING, 0, 0)
                .map(|result| result != 0);
        }
        #[cfg(not(all(target_os = "none", target_arch = "aarch64")))]
        {
            Ok(true)
        }
    }

    fn resume(&self) -> Result<(), isize> {
        #[cfg(all(target_os = "none", target_arch = "aarch64"))]
        {
            self.call(wire::RESUME_SHARED_BACKING, 0, 0)?;
        }
        Ok(())
    }
}

impl Drop for Backing {
    fn drop(&mut self) {
        #[cfg(all(target_os = "none", target_arch = "aarch64"))]
        let _ = self.call(wire::DROP_SHARED_BACKING, 0, 0);
    }
}

struct Span {
    start: usize,
    len: usize,
    #[cfg(all(target_os = "none", target_arch = "aarch64"))]
    address: usize,
    #[cfg(test)]
    bytes: Box<[AtomicU8]>,
}

impl Span {
    fn map(backing: &Backing, start: usize, len: usize) -> Result<Self, isize> {
        #[cfg(all(target_os = "none", target_arch = "aarch64"))]
        {
            let address = backing.call(wire::MAP_SHARED_BACKING, start, len)?;
            if address == 0 || address % PAGE_BYTES != 0 {
                return Err(-EIO);
            }
            return Ok(Self {
                start,
                len,
                address,
            });
        }
        #[cfg(test)]
        {
            let _ = backing;
            let mut bytes = Vec::new();
            bytes.try_reserve_exact(len).map_err(|_| -ENOMEM)?;
            bytes.resize_with(len, || AtomicU8::new(0));
            return Ok(Self {
                start,
                len,
                bytes: bytes.into_boxed_slice(),
            });
        }
        #[cfg(not(any(test, all(target_os = "none", target_arch = "aarch64"))))]
        {
            let _ = (backing, start, len);
            Err(-EOPNOTSUPP)
        }
    }

    fn bytes(&self) -> &[AtomicU8] {
        #[cfg(all(target_os = "none", target_arch = "aarch64"))]
        {
            // The backing owns exactly these dedicated, initialized pages
            // through unmap. A client may store concurrently at any offset.
            return unsafe {
                core::slice::from_raw_parts(self.address as *const AtomicU8, self.len)
            };
        }
        #[cfg(test)]
        {
            return &self.bytes;
        }
        #[cfg(not(any(test, all(target_os = "none", target_arch = "aarch64"))))]
        {
            unreachable!("no shared file span on this target")
        }
    }

    fn unmap(self, backing: &Backing) {
        #[cfg(all(target_os = "none", target_arch = "aarch64"))]
        let _ = backing.call(wire::UNMAP_SHARED_BACKING, self.address, self.len);
        #[cfg(not(all(target_os = "none", target_arch = "aarch64")))]
        let _ = backing;
    }

    fn end(&self) -> usize {
        self.start + self.len
    }

    fn load(&self, at: usize, out: &mut [u8]) {
        for (byte, source) in out.iter_mut().zip(&self.bytes()[at - self.start..]) {
            *byte = source.load(Relaxed);
        }
    }
    fn store(&self, at: usize, input: &[u8]) {
        for (&byte, dest) in input.iter().zip(&self.bytes()[at - self.start..]) {
            dest.store(byte, Relaxed);
        }
    }
}

pub(super) struct LentPages {
    backing: Backing,
    /// In their order, apart from each other.
    spans: Vec<Span>,
}

impl Drop for LentPages {
    fn drop(&mut self) {
        for span in self.spans.drain(..) {
            span.unmap(&self.backing);
        }
    }
}

impl LentPages {
    /// Pages of the file `inode` (as an open reports it) of [`scope`].
    pub(super) fn new(scope: u64, inode: u64) -> Result<Self, isize> {
        Ok(Self {
            backing: Backing::create(scope, inode)?,
            spans: Vec::new(),
        })
    }

    pub(super) fn held(&self) -> usize {
        self.spans.capacity() * size_of::<Span>()
    }

    /// Have the pages of `range` of a file of `length` bytes, those that are
    /// not lent yet filled by `read` (from an offset, the bytes it had). The
    /// name the Kernel knows the pages by.
    /// Reserve the growth and the transient block before each expansion.
    /// Reusing a span does not need space in the table.
    pub(super) fn map_charged(
        &mut self,
        range: Range<usize>,
        length: usize,
        mut reserve: impl FnMut([usize; 2]) -> Result<(), isize>,
        mut read: impl FnMut(usize, &mut [u8; PAGE_BYTES]) -> Result<usize, isize>,
    ) -> Result<i64, isize> {
        let whole = |end: usize| end.checked_next_multiple_of(PAGE_BYTES).ok_or(-EINVAL);
        let end = whole(range.end)?;
        if end > whole(length)? {
            return Err(-ENXIO);
        }
        let mut at = range.start;
        while at < end {
            let i = self.spans.partition_point(|span| span.end() <= at);
            if let Some(span) = self.spans.get(i)
                && span.start <= at
            {
                at = span.end();
                continue;
            }
            let stop = self.spans.get(i).map_or(end, |span| end.min(span.start));
            if self.spans.len() == self.spans.capacity() {
                let more = self.spans.capacity().max(4);
                let cost = more * size_of::<Span>();
                reserve([cost, self.held() + cost])?;
                self.spans.try_reserve_exact(more).map_err(|_| -ENOMEM)?;
            }
            let span = Span::map(&self.backing, at, stop - at)?;
            let mut page = [0; PAGE_BYTES];
            for pos in (at..stop).step_by(PAGE_BYTES) {
                match read(pos, &mut page) {
                    Ok(n) => {
                        page[n..].fill(0);
                        span.store(pos, &page);
                    }
                    Err(errno) => {
                        span.unmap(&self.backing);
                        return Err(errno);
                    }
                }
            }
            self.spans.insert(i, span);
            at = stop;
        }
        Ok(self.backing.key as i64)
    }

    /// Apply to each lent part of `range`.
    fn overlaps(&self, range: Range<usize>, mut apply: impl FnMut(&Span, Range<usize>)) {
        if range.is_empty() {
            return;
        }
        let first = self.spans.partition_point(|span| span.end() <= range.start);
        for span in self.spans[first..]
            .iter()
            .take_while(|span| span.start < range.end)
        {
            apply(span, span.start.max(range.start)..span.end().min(range.end));
        }
    }

    /// The bytes from `offset` on, the ones not lent read by `read`, which
    /// fills what it is given or fails.
    pub(super) fn read(
        &self,
        offset: usize,
        out: &mut [u8],
        mut read: impl FnMut(usize, &mut [u8]) -> Result<(), isize>,
    ) -> Result<(), isize> {
        let end = offset + out.len();
        let mut at = offset;
        let mut failed = Ok(());
        self.overlaps(offset..end, |span, lent| {
            if at < lent.start && failed.is_ok() {
                failed = read(at, &mut out[at - offset..lent.start - offset]);
            }
            span.load(lent.start, &mut out[lent.start - offset..lent.end - offset]);
            at = lent.end;
        });
        failed?;
        if at < end {
            read(at, &mut out[at - offset..])?;
        }
        Ok(())
    }

    /// Lay the lent bytes over `out`, the file's from `offset` on.
    pub(super) fn load(&self, offset: usize, out: &mut [u8]) {
        self.overlaps(offset..offset + out.len(), |span, lent| {
            span.load(lent.start, &mut out[lent.start - offset..lent.end - offset]);
        });
    }

    pub(super) fn store(&self, start: usize, input: &[u8]) {
        self.overlaps(start..start + input.len(), |span, lent| {
            span.store(lent.start, &input[lent.start - start..lent.end - start]);
        });
    }

    pub(super) fn clear(&self, range: Range<usize>) {
        self.overlaps(range, |span, lent| {
            for byte in &span.bytes()[lent.start - span.start..lent.end - span.start] {
                byte.store(0, Relaxed);
            }
        });
    }

    /// The parts of the file that are lent.
    pub(super) fn parts(&self) -> impl Iterator<Item = Range<usize>> + '_ {
        self.spans.iter().map(|span| span.start..span.end())
    }

    /// Whether no program has the pages any more; then none gets them until
    /// [`Self::resume`], and a last look at them is the last.
    pub(super) fn quiesce(&self) -> Result<bool, isize> {
        self.backing.quiesce()
    }

    pub(super) fn resume(&self) -> Result<(), isize> {
        self.backing.resume()
    }

    /// What a program would do.
    #[cfg(test)]
    pub(super) fn poke(&self, at: usize, input: &[u8]) {
        self.store(at, input);
    }
}
