//! Ordinary file-position policy shared by the two LinuxCompat mounts.
//!
//! A positioned transfer never advances the open description. Append writes
//! use the file's actual end even for pwrite (the existing Linux behavior).
//! A successful empty append keeps the description's existing cursor.
//! The backends still own data, extent queries, append-length observations,
//! partial transfers, persistence and their existing error ordering.

use abi::errno::EINVAL;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Transfer {
    offset: u64,
    advances: bool,
    appending: bool,
}

impl Transfer {
    /// The existing workspace convention: flags=0 is read/write at the
    /// description's position; flags=1 is an explicit pread/pwrite offset.
    pub(super) fn new(current: u64, flags: u32, offset: u64) -> Result<Self, isize> {
        match flags {
            0 => Ok(Self {
                offset: current,
                advances: true,
                appending: false,
            }),
            1 => Ok(Self {
                offset,
                advances: false,
                appending: false,
            }),
            _ => Err(-EINVAL),
        }
    }

    pub(super) const fn offset(self) -> u64 {
        self.offset
    }

    /// Only an already selected append write calls this with the observed
    /// end of its file. Keep this backend offset even for an empty write.
    pub(super) fn append_at(&mut self, end: u64) {
        self.offset = end;
        self.appending = true;
    }

    /// Advance only for a completed non-positioned transfer, by the number
    /// of bytes actually transferred, rather than by the requested length.
    /// An append which transfers nothing does not reposition the cursor to EOF.
    pub(super) fn cursor_after(self, transferred: usize) -> Result<Option<u64>, isize> {
        if self.advances && (!self.appending || transferred != 0) {
            self.offset
                .checked_add(transferred as u64)
                .map(Some)
                .ok_or(-EINVAL)
        } else {
            Ok(None)
        }
    }
}

/// SEEK_SET, SEEK_CUR and SEEK_END. Extent seeks remain the backend's.
pub(super) fn seek(
    current: u64,
    whence: u32,
    offset: i64,
    end: impl FnOnce() -> u64,
) -> Result<u64, isize> {
    let base = match whence {
        0 => 0,
        1 => current,
        2 => end(),
        _ => return Err(-EINVAL),
    };
    u64::try_from(i128::from(base) + i128::from(offset)).map_err(|_| -EINVAL)
}

/// A length no file of the mount can have.
pub(super) const EFBIG: isize = 27;

/// The length of a truncate by name: a name request has no word for all of
/// it, so its high half is the request's flags and its low half the mode's.
pub(super) fn named_length(flags: u32, mode: u64) -> u64 {
    u64::from(flags) << 32 | mode & 0xffff_ffff
}

/// The existing signed Linux length encoded in the request's offset word.
pub(super) fn truncate_length(offset: u64) -> Result<u64, isize> {
    u64::try_from(offset as i64).map_err(|_| -EINVAL)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sequential_position_is_the_actual_transferred_prefix() {
        let transfer = Transfer::new(15, 0, 999).unwrap();
        assert_eq!(transfer.offset(), 15);
        assert_eq!(transfer.cursor_after(0), Ok(Some(15)));
        assert_eq!(transfer.cursor_after(3), Ok(Some(18)));
        let mut append = transfer;
        append.append_at(30);
        assert_eq!(append.offset(), 30);
        assert_eq!(append.cursor_after(0), Ok(None));
        assert_eq!(append.cursor_after(2), Ok(Some(32)));
    }

    #[test]
    fn explicit_position_never_advances_even_for_append() {
        let mut transfer = Transfer::new(15, 1, 3).unwrap();
        assert_eq!(transfer.offset(), 3);
        assert_eq!(transfer.cursor_after(2), Ok(None));
        transfer.append_at(30);
        assert_eq!(transfer.offset(), 30);
        assert_eq!(transfer.cursor_after(0), Ok(None));
        assert_eq!(transfer.cursor_after(2), Ok(None));
    }

    #[test]
    fn standard_seek_and_truncate_keep_signed_linux_meaning() {
        assert_eq!(seek(9, 0, 3, || panic!("not a SEEK_END")), Ok(3));
        assert_eq!(seek(9, 1, -3, || panic!("not a SEEK_END")), Ok(6));
        assert_eq!(seek(9, 2, -3, || 17), Ok(14));
        assert_eq!(seek(9, 2, 3, || 17), Ok(20));
        assert_eq!(truncate_length(0), Ok(0));
        assert_eq!(truncate_length(17), Ok(17));
    }
}
