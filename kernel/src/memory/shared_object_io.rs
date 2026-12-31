//! Bounded copies for a retained memory object. User memory is never
//! accessed under the backing object's lock.
use super::{io_copy, shared_object::SharedObject};
use crate::{storage::read_cursor::ReadCursor, sync::Mutex};
use alloc::{borrow::Cow, vec::Vec};

pub(crate) fn read<F>(
    object: &Mutex<SharedObject<F>>,
    cursor: &ReadCursor,
    offset: Option<usize>,
    destination: u64,
    limit: usize,
) -> Result<isize, isize> {
    cursor.transfer(destination, offset, |start| {
        let data = object.lock().read_at(start, limit)?;
        let end = start + data.len();
        Ok((Cow::Owned(data), end))
    })
}

pub(crate) fn write<F>(
    object: &Mutex<SharedObject<F>>,
    cursor: &ReadCursor,
    offset: Option<usize>,
    append: bool,
    call: usize,
    source: u64,
    count: usize,
) -> Result<usize, isize> {
    if count == 0 {
        return Ok(0);
    }
    let mut bytes = Vec::new();
    bytes
        .try_reserve_exact(count)
        .map_err(|_| -abi::errno::ENOMEM)?;
    bytes.resize(count, 0);
    io_copy::read_current(call, source, &mut bytes)?;
    cursor.advance_write(offset, |position| {
        let mut locked = object.lock();
        let start = if append { locked.len() } else { position };
        locked.write_at(start, &bytes)?;
        Ok(start + count)
    })?;
    Ok(count)
}
