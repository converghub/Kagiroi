//! Bounded copies for a retained memory object. User memory is never
//! accessed under the backing object's lock.
use super::{io_copy, shared_object::SharedObject};
use crate::sync::Mutex;
use alloc::vec::Vec;

pub(crate) fn read<F>(
    object: &Mutex<SharedObject<F>>,
    call: usize,
    position: usize,
    destination: u64,
    limit: usize,
) -> Result<usize, isize> {
    let data = object.lock().read_at(position, limit)?;
    if !data.is_empty() {
        io_copy::write_current(call, destination, &data)?;
    }
    Ok(data.len())
}

pub(crate) fn write<F>(
    object: &Mutex<SharedObject<F>>,
    call: usize,
    position: usize,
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
    object.lock().write_at(position, &bytes)?;
    Ok(count)
}
