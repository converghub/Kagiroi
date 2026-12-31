//! Shared position and atomic delivery of file snapshots.
use crate::arch::aarch64::usermode::copy::prepare_unlocked_user_write;
use crate::sync::Mutex;
use abi::errno::EFAULT;
use alloc::borrow::Cow;

#[derive(Debug)]
pub(crate) struct ReadCursor(Mutex<usize>);

impl ReadCursor {
    pub(crate) const fn new() -> Self {
        Self(Mutex::new(0))
    }

    pub(crate) fn get(&self) -> usize {
        *self.0.lock()
    }

    pub(crate) fn seek(&self, position: usize) -> usize {
        core::mem::replace(&mut *self.0.lock(), position)
    }

    /// Capture, check and commit a relative move under the same guard
    /// that serializes ordinary transfers. A query leaves no write behind.
    pub(crate) fn shift(&self, delta: i64) -> Result<isize, isize> {
        shift_locked(&mut self.0.lock(), delta)
    }

    /// Commit already captured bytes. A positioned write never moves the
    /// shared cursor, even if the object placed the bytes at its end.
    /// The callback may lock the object, but must not touch user memory.
    pub(crate) fn advance_write(
        &self,
        offset: Option<usize>,
        commit: impl FnOnce(usize) -> Result<usize, isize>,
    ) -> Result<(), isize> {
        if let Some(start) = offset {
            commit(start)?;
        } else {
            let mut position = self.0.lock();
            *position = commit(*position)?;
        }
        Ok(())
    }

    /// Read at a fixed offset or advance the shared position only once the
    /// entire prepared output is written. A concurrent seek or read changes
    /// which snapshot must be copied.
    pub(crate) fn transfer<'a>(
        &self,
        destination: u64,
        offset: Option<usize>,
        snapshot: impl Fn(usize) -> Result<(Cow<'a, [u8]>, usize), isize>,
    ) -> Result<isize, isize> {
        loop {
            let start = offset.unwrap_or_else(|| self.get());
            let (bytes, end) = snapshot(start)?;
            if bytes.is_empty() {
                return Ok(0);
            }
            let output =
                prepare_unlocked_user_write(destination, bytes.len()).map_err(|_| -EFAULT)?;
            if offset.is_some() {
                output.copy_exact(&bytes).map_err(|_| -EFAULT)?;
            } else {
                let mut current = self.0.lock();
                if *current != start {
                    continue;
                }
                output.copy_exact(&bytes).map_err(|_| -EFAULT)?;
                *current = end;
            }
            return Ok(bytes.len() as isize);
        }
    }
}

/// The caller holds the cursor lock or owns the position in its locked table.
pub(crate) fn shift_locked(position: &mut usize, delta: i64) -> Result<isize, isize> {
    let target =
        abi::linux_descriptor::relative_position(*position, delta).ok_or(-abi::errno::EINVAL)?;
    if delta != 0 {
        *position = target;
    }
    Ok(target as isize)
}
