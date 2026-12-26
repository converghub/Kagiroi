//! An advisory file lock that ends when its owner lets go of it.
//!
//! A new process of another thread holds a copy of every descriptor until it
//! executes its program. If the owner only closed its own descriptor, the file
//! would stay locked for that moment and the next attempt would find it busy.
use std::fs::{File, TryLockError};

#[derive(Debug)]
pub(crate) struct HeldLock {
    file: File,
    owner_pid: u32,
}

impl HeldLock {
    pub(crate) fn exclusive(file: File) -> Result<Self, TryLockError> {
        file.try_lock()?;
        Ok(Self::of(file))
    }

    fn of(file: File) -> Self {
        Self {
            file,
            owner_pid: std::process::id(),
        }
    }
}

impl std::ops::Deref for HeldLock {
    type Target = File;

    fn deref(&self) -> &File {
        &self.file
    }
}

impl Drop for HeldLock {
    fn drop(&mut self) {
        if std::process::id() == self.owner_pid {
            let _ = self.file.unlock();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_lock_ends_with_its_owner_even_while_a_new_process_has_the_descriptor() {
        let file = tempfile::NamedTempFile::new().unwrap();
        let open = || File::open(file.path()).unwrap();
        let held = HeldLock::exclusive(open()).unwrap();
        assert!(HeldLock::exclusive(open()).is_err());
        // The same open file, as a process between fork and exec has it.
        let _inherited = held.try_clone().unwrap();
        drop(held);
        assert!(HeldLock::exclusive(open()).is_ok());
    }
}
