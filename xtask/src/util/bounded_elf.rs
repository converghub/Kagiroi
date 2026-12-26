use object::read::{ReadCache, ReadRef};
use std::cell::Cell;
use std::fs::File;

/// Charge ELF reads, including strings, before the cache allocates buffers.
#[derive(Clone, Copy)]
pub(crate) struct BoundedElfRead<'a> {
    pub(crate) cache: &'a ReadCache<File>,
    pub(crate) remaining: &'a Cell<u64>,
}

impl<'a> ReadRef<'a> for BoundedElfRead<'a> {
    fn len(self) -> std::result::Result<u64, ()> {
        self.cache.len()
    }

    fn read_bytes_at(self, offset: u64, size: u64) -> std::result::Result<&'a [u8], ()> {
        self.remaining
            .set(self.remaining.get().checked_sub(size).ok_or(())?);
        self.cache.read_bytes_at(offset, size)
    }

    fn read_bytes_at_until(
        self,
        range: std::ops::Range<u64>,
        delimiter: u8,
    ) -> std::result::Result<&'a [u8], ()> {
        let maximum = range.end.checked_sub(range.start).ok_or(())?.min(4096);
        self.remaining
            .set(self.remaining.get().checked_sub(maximum).ok_or(())?);
        let bytes = self.cache.read_bytes_at_until(range, delimiter)?;
        // object 0.36.7 reads strings in chunks of at most 256 bytes. Keep
        // that lookahead charged on success; an error keeps the full reserve.
        let consumed = maximum.min(bytes.len() as u64 + 256);
        self.remaining
            .set(self.remaining.get() + maximum - consumed);
        Ok(bytes)
    }
}
