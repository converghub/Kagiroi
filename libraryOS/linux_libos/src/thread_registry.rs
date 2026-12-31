//! What `rseq` and `set_robust_list` registered for the threads of the
//! process (stage C1, `image/thread_state.rs`), and each thread's alternate
//! stack (stage B2-2, `image/signal.rs`): the rules, tested on the host.
//!
//! The Kernel kept these per task and walked nothing: no robust list is
//! followed when a thread ends and no sequence is restarted, so the record
//! needs no fact only the Kernel holds. The libOS keeps the same record per
//! thread, keyed by the generation-bearing public task number. Threads
//! need no TLS allocation. A fork child keeps its own thread's robust
//! list and alternate stack and no rseq registration (the Kernel reset rseq
//! at every clone and copied the rest); exec starts with none.
//!
//! A record never leaves while its thread lives: it leaves when the thread
//! exits. A new task identity never inherits a record from the last use
//! of a stack, TLS block or PID slot. The table is a chain of
//! chunks (`Chunk`): when every slot holds a live thread, the caller links
//! another chunk of its own memory and stores again; nothing is dropped to
//! make room.

use crate::linux_values::{RSEQ_FLAG_UNREGISTER, RSEQ_MIN_LEN};

const EBUSY: i64 = abi::errno::EBUSY as i64;
const EINVAL: i64 = abi::errno::EINVAL as i64;

/// One thread's registrations (zero: none).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Record {
    pub rseq_ptr: u64,
    pub rseq_len: u32,
    pub rseq_flags: u32,
    pub rseq_sig: u32,
    pub robust_head: u64,
    pub robust_len: u64,
    /// The alternate stack (`ss_sp`, `ss_size`, `ss_flags`; zero: none).
    pub altstack: [u64; 3],
}

impl Record {
    const NONE: Self = Self {
        rseq_ptr: 0,
        rseq_len: 0,
        rseq_flags: 0,
        rseq_sig: 0,
        robust_head: 0,
        robust_len: 0,
        altstack: [0; 3],
    };

    /// No rseq registration.
    pub fn without_rseq(self) -> Self {
        Self {
            rseq_ptr: 0,
            rseq_len: 0,
            rseq_flags: 0,
            rseq_sig: 0,
            ..self
        }
    }

    /// No alternate stack.
    pub fn without_altstack(self) -> Self {
        Self {
            altstack: [0; 3],
            ..self
        }
    }

    /// The record with the alternate stack `words`; a stack of size zero is
    /// none (disabled), kept as zero so that it frees an empty record.
    pub fn with_altstack(self, words: [u64; 3]) -> Self {
        Self {
            altstack: if words[1] == 0 { [0; 3] } else { words },
            ..self
        }
    }
}

#[derive(Clone, Copy)]
struct Slot {
    used: bool,
    key: u64,
    record: Record,
}

/// The records of at most `N` threads (one chunk of the table).
pub struct Registry<const N: usize> {
    slots: [Slot; N],
}

impl<const N: usize> Default for Registry<N> {
    fn default() -> Self {
        Self::new()
    }
}

impl<const N: usize> Registry<N> {
    pub const fn new() -> Self {
        Self {
            slots: [Slot {
                used: false,
                key: 0,
                record: Record::NONE,
            }; N],
        }
    }

    fn position(&self, key: u64) -> Option<usize> {
        self.slots
            .iter()
            .position(|slot| slot.used && slot.key == key)
    }

    /// The record of thread `key` (none: zero).
    pub fn get(&self, key: u64) -> Record {
        self.position(key)
            .map_or(Record::NONE, |index| self.slots[index].record)
    }

    /// Replace the record of thread `key`; a zero record frees its slot.
    /// `false`: a new thread finds no free slot here (nothing changed).
    pub fn set(&mut self, key: u64, record: Record) -> bool {
        let index = self.position(key);
        if record == Record::NONE {
            if let Some(index) = index {
                self.slots[index].used = false;
            }
            return true;
        }
        let Some(index) = index.or_else(|| self.slots.iter().position(|slot| !slot.used)) else {
            return false;
        };
        self.slots[index] = Slot {
            used: true,
            key,
            record,
        };
        true
    }

    /// Live records.
    pub fn live(&self) -> usize {
        self.slots.iter().filter(|slot| slot.used).count()
    }

    fn holds(&self, key: u64) -> bool {
        self.position(key).is_some()
    }

    fn has_room(&self) -> bool {
        self.slots.iter().any(|slot| !slot.used)
    }

    fn clear(&mut self) {
        for slot in &mut self.slots {
            slot.used = false;
        }
    }
}

/// Every slot of the table holds a live thread: link another chunk.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Full;

/// The table: a chunk in place and the chunks linked after it.
pub struct Chunk<const N: usize> {
    registry: Registry<N>,
    next: *mut Chunk<N>,
}

impl<const N: usize> Default for Chunk<N> {
    fn default() -> Self {
        Self::new()
    }
}

impl<const N: usize> Chunk<N> {
    pub const fn new() -> Self {
        Self {
            registry: Registry::new(),
            next: core::ptr::null_mut(),
        }
    }

    fn each(&mut self, mut f: impl FnMut(&mut Registry<N>) -> bool) -> bool {
        let mut chunk: *mut Chunk<N> = self;
        while !chunk.is_null() {
            // SAFETY: `self` and the chunks `link` attached (live, exclusive
            // to this table; `link`'s contract).
            let current = unsafe { &mut *chunk };
            if f(&mut current.registry) {
                return true;
            }
            chunk = current.next;
        }
        false
    }

    /// The record of thread `key` (none: zero).
    pub fn get(&mut self, key: u64) -> Record {
        let mut found = Record::NONE;
        self.each(|registry| {
            let held = registry.holds(key);
            if held {
                found = registry.get(key);
            }
            held
        });
        found
    }

    /// Replace the record of thread `key` where it is, or give a new thread
    /// a free slot of any chunk; a zero record frees its slot. `Full`: every
    /// slot holds a live thread (nothing changed; link a chunk and ask
    /// again).
    pub fn set(&mut self, key: u64, record: Record) -> Result<(), Full> {
        if self.each(|registry| registry.holds(key) && registry.set(key, record)) {
            return Ok(());
        }
        if record == Record::NONE
            || self.each(|registry| registry.has_room() && registry.set(key, record))
        {
            return Ok(());
        }
        Err(Full)
    }

    /// Link `more` after the last chunk.
    ///
    /// # Safety
    /// `more` is a valid, writable chunk linked nowhere else that lives as
    /// long as this table and is used only through it.
    pub unsafe fn link(&mut self, more: *mut Chunk<N>) {
        let mut chunk: *mut Chunk<N> = self;
        loop {
            // SAFETY: as in `each`; `more` per this function's contract.
            let current = unsafe { &mut *chunk };
            if current.next.is_null() {
                current.next = more;
                return;
            }
            chunk = current.next;
        }
    }

    /// Live records of every chunk.
    pub fn live(&mut self) -> usize {
        let mut count = 0;
        self.each(|registry| {
            count += registry.live();
            false
        });
        count
    }

    /// Move only the caller's robust list and alternate stack to the
    /// fork child's new identity. Rseq starts unregistered.
    pub fn after_fork(&mut self, parent: u64, child: u64) {
        let kept = self.get(parent).without_rseq();
        self.each(|registry| {
            registry.clear();
            false
        });
        // The first chunk has room now.
        let _ = self.set(child, kept);
    }
}

/// `set_robust_list(head, len)`: the Kernel refused only a zero head or
/// length (Linux requires the length of `struct robust_list_head`).
pub const fn robust_list_ok(head: u64, len: u64) -> bool {
    head != 0 && len != 0
}

/// What an `rseq` call does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Rseq {
    /// Mark the area at `ptr` as registered, then record it.
    Register,
    /// Mark the registered area (`ptr`, `len`) as no longer registered,
    /// then drop it.
    Unregister { ptr: u64, len: u32 },
}

/// `rseq(ptr, len, flags, sig)` of a thread whose record is `current`: what
/// to do, or the error (negative). The order of the checks is the Kernel's.
/// An area already registered may be registered again (any signature);
/// another one is EBUSY.
pub fn rseq_call(current: &Record, ptr: u64, len: u32, flags: u32) -> Result<Rseq, i64> {
    if flags & !RSEQ_FLAG_UNREGISTER != 0 {
        return Err(-EINVAL);
    }
    if flags & RSEQ_FLAG_UNREGISTER != 0 {
        if current.rseq_ptr == 0 || (ptr != 0 && current.rseq_ptr != ptr) {
            return Err(-EINVAL);
        }
        return Ok(Rseq::Unregister {
            ptr: current.rseq_ptr,
            len: current.rseq_len,
        });
    }
    if ptr == 0 || len < RSEQ_MIN_LEN {
        return Err(-EINVAL);
    }
    if current.rseq_ptr != 0 && current.rseq_ptr != ptr {
        return Err(-EBUSY);
    }
    Ok(Rseq::Register)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rseq(ptr: u64, len: u32) -> Record {
        Record {
            rseq_ptr: ptr,
            rseq_len: len,
            ..Record::default()
        }
    }

    fn chunk<const N: usize>() -> *mut Chunk<N> {
        Box::into_raw(Box::new(Chunk::new()))
    }

    /// Store as the libOS does: link a chunk when the table is full.
    fn store<const N: usize>(table: &mut Chunk<N>, key: u64, record: Record) {
        while table.set(key, record).is_err() {
            // SAFETY: a fresh chunk for this table only (leaked by the test).
            unsafe { table.link(chunk()) };
        }
    }

    #[test]
    fn records_are_per_thread_and_a_zero_record_frees_its_slot() {
        let mut table = Chunk::<4>::new();
        store(&mut table, 10, rseq(0x1000, 32));
        store(
            &mut table,
            20,
            Record {
                robust_head: 0x2000,
                robust_len: 24,
                ..Record::default()
            },
        );
        assert_eq!(table.get(10), rseq(0x1000, 32));
        assert_eq!(table.get(20).robust_head, 0x2000);
        assert_eq!(table.get(30), Record::default());
        store(&mut table, 10, Record::default());
        assert_eq!(table.get(10), Record::default());
        assert_eq!(table.live(), 1);
    }

    #[test]
    fn a_full_table_refuses_until_a_chunk_is_linked_and_drops_no_live_record() {
        let mut table = Chunk::<2>::new();
        assert_eq!(table.set(1, rseq(0x1000, 8)), Ok(()));
        assert_eq!(table.set(2, rseq(0x2000, 8)), Ok(()));
        assert_eq!(table.set(3, rseq(0x3000, 8)), Err(Full));
        assert_eq!(table.get(1), rseq(0x1000, 8), "nothing gives way");
        // An existing record is replaced in place, and a thread that ends
        // frees its slot, even in a full table.
        assert_eq!(table.set(2, rseq(0x2100, 8)), Ok(()));
        assert_eq!(table.set(3, Record::default()), Ok(()));
        // SAFETY: a fresh chunk for this table only.
        unsafe { table.link(chunk()) };
        assert_eq!(table.set(3, rseq(0x3000, 8)), Ok(()));
        assert_eq!(table.set(4, rseq(0x4000, 8)), Ok(()));
        assert_eq!(table.set(5, rseq(0x5000, 8)), Err(Full));
        assert_eq!(
            [1, 2, 3, 4].map(|key| table.get(key).rseq_ptr),
            [0x1000, 0x2100, 0x3000, 0x4000]
        );
        // The slot of a thread that ended in the first chunk serves the next.
        assert_eq!(table.set(1, Record::default()), Ok(()));
        assert_eq!(table.set(5, rseq(0x5000, 8)), Ok(()));
        assert_eq!(table.live(), 4);
    }

    #[test]
    fn three_hundred_live_threads_each_keep_their_alternate_stack() {
        let mut table = Chunk::<256>::new();
        for key in 1..=300u64 {
            store(
                &mut table,
                key,
                Record::default().with_altstack([key << 16, 0x4000, 0]),
            );
        }
        assert_eq!(table.live(), 300);
        for key in [1u64, 2, 256, 257, 300] {
            assert_eq!(table.get(key).altstack, [key << 16, 0x4000, 0], "{key}");
        }
        // Threads that exit leave; the first one's stays.
        for key in 2..=300u64 {
            assert_eq!(table.set(key, Record::default()), Ok(()));
        }
        assert_eq!(table.live(), 1);
        assert_eq!(table.get(1).altstack, [1 << 16, 0x4000, 0]);
        // A fork child: only its own thread, with its alternate stack.
        store(&mut table, 299, rseq(0x9000, 32));
        table.after_fork(1, 1);
        assert_eq!(table.live(), 1);
        assert_eq!(table.get(1).altstack, [1 << 16, 0x4000, 0]);
        assert_eq!(table.get(299), Record::default());
    }

    #[test]
    fn fork_rekeys_the_calling_task_even_when_two_threads_share_tls() {
        let mut table = Chunk::<4>::new();
        let caller = rseq(0x6000, 32).with_altstack([0xa000, 0x4000, 0]);
        store(&mut table, 0x1100, caller);
        store(
            &mut table,
            0x1101,
            Record::default().with_altstack([0xb000, 0x4000, 0]),
        );
        assert_eq!(table.get(0x2100), Record::default());
        table.after_fork(0x1100, 0x2100);
        assert_eq!(table.get(0x1100), Record::default());
        assert_eq!(table.get(0x1101), Record::default());
        assert_eq!(table.get(0x2100), caller.without_rseq());
        assert_eq!(table.live(), 1);
    }

    #[test]
    fn a_fork_child_keeps_its_robust_list_and_no_rseq() {
        let mut registry = Chunk::<4>::new();
        let mine = Record {
            rseq_ptr: 0x1000,
            rseq_len: 32,
            rseq_flags: 0,
            rseq_sig: 0xd428_bc00,
            robust_head: 0x2000,
            robust_len: 24,
            altstack: [0x9000, 0x4000, 0],
        };
        store(&mut registry, 10, mine);
        store(&mut registry, 20, rseq(0x3000, 32));
        registry.after_fork(10, 10);
        assert_eq!(
            registry.get(10),
            Record {
                robust_head: 0x2000,
                robust_len: 24,
                altstack: [0x9000, 0x4000, 0],
                ..Record::default()
            }
        );
        assert_eq!(registry.get(20), Record::default());
        // Without a robust list nothing is left.
        store(&mut registry, 10, rseq(0x1000, 32));
        registry.after_fork(10, 10);
        assert_eq!(registry.live(), 0);
    }

    #[test]
    fn a_new_thread_drops_the_alternate_stack_and_a_disabled_one_is_none() {
        let mut registry = Chunk::<4>::new();
        let reused = Record {
            robust_head: 0x2000,
            robust_len: 24,
            altstack: [0x9000, 0x4000, 1 << 31],
            ..rseq(0x1000, 32)
        };
        store(&mut registry, 10, reused);
        // The new thread on that block: its robust list stays (glibc sets it
        // again), its alternate stack does not.
        let fresh = registry.get(10).without_rseq().without_altstack();
        assert_eq!(rseq_call(&fresh, 0x3000, 32, 0), Ok(Rseq::Register));
        store(&mut registry, 10, fresh);
        assert_eq!(registry.get(10).altstack, [0; 3]);
        assert_eq!(registry.get(10).robust_head, 0x2000);
        // Disabling the only registration frees the slot.
        store(
            &mut registry,
            20,
            Record::default().with_altstack([0x9000, 0x4000, 0]),
        );
        let disabled = registry.get(20).with_altstack([0, 0, 2]);
        store(&mut registry, 20, disabled);
        assert_eq!(registry.get(20), Record::default());
        assert_eq!(registry.live(), 1);
    }

    #[test]
    fn rseq_answers_keep_the_former_kernel_order() {
        let none = Record::default();
        let mine = rseq(0x1000, 32);
        assert_eq!(rseq_call(&none, 0x1000, 32, 2), Err(-22));
        assert_eq!(rseq_call(&mine, 0x2000, 32, 3), Err(-22));
        assert_eq!(rseq_call(&none, 0, 32, 0), Err(-22));
        assert_eq!(rseq_call(&none, 0x1000, 7, 0), Err(-22));
        assert_eq!(
            rseq_call(&mine, 0x2000, 4, 0),
            Err(-22),
            "length before EBUSY"
        );
        assert_eq!(rseq_call(&none, 0x1000, 8, 0), Ok(Rseq::Register));
        assert_eq!(rseq_call(&mine, 0x1000, 32, 0), Ok(Rseq::Register));
        assert_eq!(rseq_call(&mine, 0x2000, 32, 0), Err(-16));
        assert_eq!(rseq_call(&none, 0, 0, 1), Err(-22));
        assert_eq!(rseq_call(&mine, 0x2000, 32, 1), Err(-22));
        let unregister = Ok(Rseq::Unregister {
            ptr: 0x1000,
            len: 32,
        });
        assert_eq!(rseq_call(&mine, 0, 0, 1), unregister);
        assert_eq!(rseq_call(&mine, 0x1000, 4, 1), unregister);
    }

    #[test]
    fn robust_list_needs_a_head_and_a_length() {
        assert!(robust_list_ok(0x1000, 24));
        assert!(robust_list_ok(0x1000, 7));
        assert!(!robust_list_ok(0, 24));
        assert!(!robust_list_ok(0x1000, 0));
    }
}
