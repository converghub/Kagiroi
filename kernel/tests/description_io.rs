//! Host exercise of the production shared position and memory transfer
//! code. Only the page backing and the user buffers are test doubles.
extern crate alloc;

use abi::errno::{EFAULT, EPERM};
use std::sync::Arc;

mod sync {
    pub use spin::Mutex;
}

mod arch {
    pub mod aarch64 {
        pub mod usermode {
            pub mod copy {
                pub struct Output(pub u64);
                pub fn prepare_unlocked_user_write(dst: u64, _: usize) -> Result<Output, ()> {
                    (dst != 0).then_some(Output(dst)).ok_or(())
                }
                impl Output {
                    pub fn copy_exact(&self, bytes: &[u8]) -> Result<(), ()> {
                        if self.0 == 1 {
                            return Err(());
                        }
                        assert_eq!(bytes, [self.0 as u8]);
                        Ok(())
                    }
                }
            }
        }
    }
}

#[path = "../src/storage/read_cursor.rs"]
mod read_cursor;
mod storage {
    pub(crate) use crate::read_cursor;
}
mod io_copy {
    pub fn read_current(call: usize, src: u64, bytes: &mut [u8]) -> Result<(), isize> {
        assert_eq!(call, 64);
        if src == 0 {
            return Err(-abi::errno::EFAULT);
        }
        bytes.fill(src as u8);
        Ok(())
    }
}
mod shared_object {
    pub struct SharedObject<F>(pub Vec<u8>, pub F);
    impl<F> SharedObject<F> {
        pub fn len(&self) -> usize {
            self.0.len()
        }
        pub fn write_at(&mut self, start: usize, bytes: &[u8]) -> Result<(), isize> {
            if bytes.first() == Some(&1) {
                return Err(-abi::errno::EPERM);
            }
            let end = start + bytes.len();
            self.0.resize(self.0.len().max(end), 0);
            self.0[start..end].copy_from_slice(bytes);
            Ok(())
        }
        pub fn read_at(&self, start: usize, max: usize) -> Result<Vec<u8>, isize> {
            Ok(self.0.iter().copied().skip(start).take(max).collect())
        }
    }
}
#[path = "../src/memory/shared_object_io.rs"]
mod shared_object_io;
use read_cursor::ReadCursor;
use shared_object::SharedObject;
use shared_object_io::{read, write};
use sync::Mutex;

#[test]
fn an_alias_shares_successful_advances_only_and_positioned_appends_do_not_seek() {
    let memory = Mutex::new(SharedObject(vec![12, 13, 14], ()));
    let original = Arc::new(ReadCursor::new());
    let alias = original.clone();
    let other_open = ReadCursor::new();
    assert_eq!(read(&memory, &original, None, 12, 1), Ok(1));
    assert_eq!(read(&memory, &alias, None, 0, 1), Err(-EFAULT));
    assert_eq!(read(&memory, &alias, None, 1, 1), Err(-EFAULT));
    assert_eq!(read(&memory, &alias, None, 13, 1), Ok(1));
    assert_eq!(read(&memory, &alias, Some(0), 12, 1), Ok(1));
    assert_eq!(write(&memory, &alias, None, false, 64, 0, 1), Err(-EFAULT));
    assert_eq!(write(&memory, &alias, None, false, 64, 1, 1), Err(-EPERM));
    assert_eq!(write(&memory, &alias, Some(0), true, 64, 15, 1), Ok(1));
    assert_eq!(original.get(), 2);
    assert_eq!(write(&memory, &original, None, true, 64, 16, 1), Ok(1));
    assert_eq!(alias.get(), 5);
    assert_eq!(read(&memory, &alias, None, 0, 1), Ok(0));
    assert_eq!(write(&memory, &alias, None, true, 64, 0, 0), Ok(0));
    assert_eq!(original.seek(3), 5);
    assert_eq!(read(&memory, &alias, None, 15, 1), Ok(1));
    assert_eq!(other_open.get(), 0);
    assert_eq!(memory.lock().0, [12, 13, 14, 15, 16]);
}

#[test]
fn overlapping_writers_reserve_disjoint_chunks_across_descriptions() {
    for append in [false, true] {
        let memory = Mutex::new(SharedObject(Vec::new(), ()));
        let shared = ReadCursor::new();
        std::thread::scope(|threads| {
            for tag in 2..=9 {
                let object = &memory;
                let common = &shared;
                threads.spawn(move || {
                    let independent = ReadCursor::new();
                    let cursor = if append { &independent } else { common };
                    for _ in 0..100 {
                        assert_eq!(write(object, cursor, None, append, 64, tag, 17), Ok(17));
                    }
                });
            }
        });
        assert_eq!(shared.get(), if append { 0 } else { 8 * 100 * 17 });
        let data = memory.lock();
        assert_eq!(data.len(), 8 * 100 * 17);
        let mut counts = [0; 8];
        for chunk in data.0.chunks_exact(17) {
            assert!(chunk.iter().all(|x| x == &chunk[0]));
            counts[chunk[0] as usize - 2] += 1;
        }
        assert_eq!(counts, [100; 8]);
    }
}

#[test]
fn relative_moves_report_the_new_position_and_reject_underflow_or_overflow_without_writing() {
    use abi::errno::EINVAL;
    let cursor = ReadCursor::new();
    let max = isize::MAX as usize;
    assert_eq!(cursor.shift(0), Ok(0));
    assert_eq!(cursor.shift(-1), Err(-EINVAL));
    assert_eq!(cursor.shift(4), Ok(4));
    assert_eq!(cursor.shift(-3), Ok(1));
    assert_eq!(cursor.shift(i64::MIN), Err(-EINVAL));
    assert_eq!(cursor.shift(0), Ok(1));
    assert_eq!(cursor.seek(max), 1);
    assert_eq!(cursor.shift(1), Err(-EINVAL));
    assert_eq!(cursor.shift(i64::MAX), Err(-EINVAL));
    assert_eq!(cursor.get(), max);
    assert_eq!(cursor.shift(-(max as i64)), Ok(0));
    let mut private = max;
    assert_eq!(read_cursor::shift_locked(&mut private, 1), Err(-EINVAL));
    assert_eq!(private, max);
    assert_eq!(
        read_cursor::shift_locked(&mut private, -(max as i64)),
        Ok(0)
    );
    assert_eq!(private, 0);
}

#[test]
fn concurrent_relative_seeks_and_queries_never_replay_or_lose_a_step() {
    const WRITERS: usize = 6;
    const STEPS: usize = 512;
    let cursor = Arc::new(ReadCursor::new());
    let start = std::sync::Barrier::new(WRITERS + 1);
    let mut positions = std::thread::scope(|scope| {
        let workers: Vec<_> = (0..WRITERS)
            .map(|_| {
                let alias = Arc::clone(&cursor);
                let start = &start;
                scope.spawn(move || {
                    let mut observed = Vec::with_capacity(STEPS);
                    start.wait();
                    for _ in 0..STEPS {
                        observed.push(alias.shift(1).unwrap() as usize);
                    }
                    observed
                })
            })
            .collect();
        start.wait();
        let mut last = 0;
        for _ in 0..STEPS * WRITERS {
            let position = cursor.shift(0).unwrap();
            assert!(position >= last);
            last = position;
        }
        let mut positions = Vec::with_capacity(WRITERS * STEPS);
        for worker in workers {
            positions.extend(worker.join().unwrap());
        }
        positions
    });
    assert_eq!(cursor.get(), WRITERS * STEPS);
    positions.sort_unstable();
    assert!(positions.into_iter().eq(1..=WRITERS * STEPS));
}

#[test]
fn read_retries_from_the_live_position_if_a_shared_cursor_moves_during_preparation() {
    use std::borrow::Cow;
    let cursor = Arc::new(ReadCursor::new());
    let alias = Arc::clone(&cursor);
    let visited = std::cell::RefCell::new(Vec::new());
    let result = cursor.transfer(13, None, |start| {
        visited.borrow_mut().push(start);
        let bytes = vec![12 + start as u8];
        if start == 0 {
            assert_eq!(alias.shift(1), Ok(1));
        }
        Ok((Cow::Owned(bytes), start + 1))
    });
    assert_eq!(visited.into_inner(), [0, 1]);
    assert_eq!(result, Ok(1));
    assert_eq!(cursor.shift(0), Ok(2));
}

#[path = "fixtures/source_order.rs"]
mod source_order;

#[test]
fn signed_relative_moves_select_the_held_cursor_once() {
    source_order::in_order(
        "proc/descriptor_io.rs",
        "fn seek_form(",
        &[
            "abi::linux_descriptor::Seek::decode(offset, whence)",
            "with_fds(pid, |fds| fds.seek(fd, operation))",
        ],
    );
    source_order::in_order(
        "proc/resident_descriptors.rs",
        "pub(crate) fn seek(",
        &[
            "self.get_mut(fd).ok_or(-abi::errno::EBADF)?",
            "pinned_file(&entry.kind)",
            "Some(file) => Some(file.position.as_ref())",
            "Some(&entry.shared.position)",
            "(Seek::Set(position), Some(cursor)) => Ok(cursor.seek(position) as isize)",
            "(Seek::Current(delta), Some(cursor)) => cursor.shift(delta)",
            "shift_locked(&mut entry.offset, delta)",
        ],
    );
    source_order::in_order(
        "storage/boot_open.rs",
        "pub(crate) fn effect(",
        &[
            "Public::Seek { offset, whence }",
            "let file = pinned(pid, fd)?",
            "Seek::decode(offset, whence).ok_or(-abi::errno::EINVAL)?",
            "Seek::Set(position) => Ok(file.position.seek(position) as isize)",
            "Seek::Current(delta) => file.position.shift(delta)",
        ],
    );
}
