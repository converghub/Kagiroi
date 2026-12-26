//! Linux getdents64 wire records.

const HEADER: usize = 19;

/// The padded record size, including the terminating NUL.
pub fn record_len(name_len: usize) -> Option<usize> {
    let size = name_len
        .checked_add(HEADER + 1)?
        .checked_next_multiple_of(8)?;
    u16::try_from(size).ok().map(usize::from)
}

/// Write one record, leaving the output untouched if it cannot fit.
pub fn write_record(
    out: &mut [u8],
    name: &[u8],
    inode: u64,
    file_type: u8,
    cookie: usize,
) -> Option<usize> {
    let size = record_len(name.len())?;
    let record = out.get_mut(..size)?;
    record.fill(0);
    record[..8].copy_from_slice(&inode.to_le_bytes());
    record[8..16].copy_from_slice(&(cookie as i64).to_le_bytes());
    record[16..18].copy_from_slice(&(size as u16).to_le_bytes());
    record[18] = file_type;
    record[HEADER..HEADER + name.len()].copy_from_slice(name);
    Some(size)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encodes_one_record_without_allocating_or_touching_its_suffix() {
        let mut bytes = [0xff; 40];
        let name = b"1\xff";
        assert_eq!(write_record(&mut bytes[..23], name, 42, 10, 13), None);
        assert_eq!(bytes, [0xff; 40]);
        assert_eq!(write_record(&mut bytes, name, 42, 10, 13), Some(24));
        assert_eq!(&bytes[..8], &42u64.to_le_bytes());
        assert_eq!(&bytes[8..16], &13i64.to_le_bytes());
        assert_eq!(&bytes[16..24], &[24, 0, 10, b'1', 0xff, 0, 0, 0]);
        assert_eq!(&bytes[24..], &[0xff; 16]);
        assert_eq!(record_len(usize::MAX), None);
        assert_eq!(record_len(usize::from(u16::MAX)), None);
    }
}
