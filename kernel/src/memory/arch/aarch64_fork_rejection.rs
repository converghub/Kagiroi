// Allocation-free, first-cause fork diagnostic. No lookup or resource authority.
use abi::fork_rejection::{self as wire, Cause, Context, Domain, Record, Site};
use core::sync::atomic::{AtomicU64, Ordering};

#[repr(C, align(4096))]
pub struct Mirror {
    header: [AtomicU64; wire::HEADER_WORDS],
    entries: [[AtomicU64; wire::RECORD_WORDS]; wire::CAPACITY],
    reserved: [AtomicU64; 120],
}
const _: () = {
    assert!(core::mem::size_of::<Mirror>() == wire::BYTES);
    assert!(core::mem::offset_of!(Mirror, header) == 0);
    assert!(core::mem::offset_of!(Mirror, entries) == wire::HEADER_WORDS * 8);
    assert!(
        core::mem::offset_of!(Mirror, reserved)
            == (wire::HEADER_WORDS + wire::CAPACITY * wire::RECORD_WORDS) * 8
    );
};
impl Mirror {
    const fn new() -> Self {
        Self {
            header: [
                AtomicU64::new(wire::MAGIC),
                AtomicU64::new(wire::VERSION),
                AtomicU64::new(wire::CAPACITY as u64),
                AtomicU64::new(wire::RECORD_BYTES as u64),
                AtomicU64::new(0),
                AtomicU64::new(0),
                AtomicU64::new(0),
                AtomicU64::new(0),
            ],
            entries: [const { [const { AtomicU64::new(0) }; wire::RECORD_WORDS] }; wire::CAPACITY],
            reserved: [const { AtomicU64::new(0) }; 120],
        }
    }
    fn claim(&self) -> Option<usize> {
        let next = self.header[4].fetch_update(Ordering::AcqRel, Ordering::Acquire, |n| {
            (n < wire::CAPACITY as u64).then_some(n + 1)
        });
        match next {
            Ok(index) => Some(index as usize),
            Err(_) => {
                let _ = self.header[5].fetch_update(Ordering::Relaxed, Ordering::Relaxed, |n| {
                    Some(n.saturating_add(1))
                });
                None
            }
        }
    }
    fn publish(&self, index: usize, record: Record) {
        let words = record.words();
        let destination = &self.entries[index];
        destination[0].store(record.revision - 1, Ordering::Release);
        core::sync::atomic::fence(Ordering::SeqCst);
        for (cell, value) in destination[1..].iter().zip(&words[1..]) {
            cell.store(*value, Ordering::Relaxed);
        }
        destination[0].store(record.revision, Ordering::Release);
    }
    #[cfg(test)]
    fn bytes(&self) -> [u8; wire::BYTES] {
        let mut result = [0; wire::BYTES];
        for (index, word) in self
            .header
            .iter()
            .chain(self.entries.iter().flatten())
            .chain(self.reserved.iter())
            .enumerate()
        {
            result[index * 8..index * 8 + 8]
                .copy_from_slice(&word.load(Ordering::Acquire).to_le_bytes());
        }
        result
    }
}
#[unsafe(no_mangle)]
pub static KAGIROI_FORK_REJECTION_V1: Mirror = Mirror::new();

/// Owned by one actual fork caller. It is never cloned or found through a TID.
pub(crate) struct Attempt<'a> {
    mirror: &'a Mirror,
    caller: Option<u32>,
    owner: Option<u32>,
    child: Option<u32>,
    root: Option<(u64, u64)>,
    maximum_pages: Option<u64>,
    publication: u64,
    cleanup: u64,
    failed: bool,
    record: Option<(usize, Record)>,
    not_sync: core::marker::PhantomData<core::cell::Cell<()>>,
}
impl Attempt<'static> {
    pub(crate) fn new(caller: u32, owner: u32) -> Self {
        Self::with_mirror(&KAGIROI_FORK_REJECTION_V1, caller, owner)
    }
}
impl<'a> Attempt<'a> {
    fn with_mirror(mirror: &'a Mirror, caller: u32, owner: u32) -> Self {
        let valid = |pid| abi::proc::exact_pid_identity_is_valid_v1(pid).then_some(pid);
        Self {
            mirror,
            caller: valid(caller),
            owner: valid(owner),
            child: None,
            root: None,
            maximum_pages: None,
            publication: 0,
            cleanup: 0,
            failed: false,
            record: None,
            not_sync: core::marker::PhantomData,
        }
    }
    pub(crate) fn child(&mut self, pid: u32) {
        self.child = abi::proc::exact_pid_identity_is_valid_v1(pid).then_some(pid);
    }
    pub(crate) fn root(&mut self, root: u64, generation: u64) {
        if self.child.is_some() && root != 0 && root % 4096 == 0 && generation != 0 {
            self.root = Some((root, generation));
            self.publication = 1;
        }
    }
    pub(crate) fn maximum_pages(&mut self, n: usize) {
        self.maximum_pages = Some(n as u64);
    }
    pub(crate) fn published(&mut self) {
        self.publication = 2;
        self.refresh();
    }
    pub(crate) fn copy_returned(&mut self) {
        self.cleanup |= wire::CLEANUP_COPY_RETURNED;
        self.refresh();
    }
    pub(crate) fn returned(&mut self, error: isize) {
        if let Some((_, record)) = &mut self.record {
            record.returned = Some(error as i64);
        }
        self.refresh();
    }
    fn refresh(&mut self) {
        if let Some((index, record)) = &mut self.record {
            record.publication = self.publication;
            record.cleanup = self.cleanup;
            record.revision += 2;
            self.mirror.publish(*index, *record);
        }
    }
    pub(crate) fn reject(
        &mut self,
        site: Site,
        domain: Domain,
        raw: i64,
        mapped: isize,
        context: Context,
    ) {
        if self.failed {
            return;
        }
        self.failed = true;
        if let Some(index) = self.mirror.claim() {
            let record = Record {
                revision: 2,
                sequence: (index + 1) as u64,
                caller: self.caller,
                owner: self.owner,
                child: self.child,
                root: self.root,
                cause: Cause {
                    site,
                    domain,
                    raw,
                    mapped: mapped as i64,
                    context,
                },
                returned: None,
                maximum_pages: self.maximum_pages,
                publication: self.publication,
                cleanup: self.cleanup,
            };
            self.mirror.publish(index, record);
            self.record = Some((index, record));
        }
    }
    pub(crate) fn errno(&mut self, site: Site, error: isize, context: Context) -> isize {
        self.reject(site, Domain::Errno, error as i64, error, context);
        error
    }
    pub(crate) fn predicate(&mut self, site: Site, error: isize, context: Context) -> isize {
        self.reject(site, Domain::Predicate, 0, error, context);
        error
    }
    pub(crate) fn allocation(&mut self, site: Site, error: isize, context: Context) -> isize {
        self.reject(site, Domain::AllocationFailed, 0, error, context);
        error
    }
}
impl Drop for Attempt<'_> {
    fn drop(&mut self) {
        self.cleanup |= wire::CLEANUP_CALLER_GUARD_DROPPED;
        self.refresh();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn complete(mirror: &Mirror, index: usize) -> Record {
        match wire::decode(&mirror.bytes()).unwrap().records[index] {
            wire::Observation::Complete(record) => record,
            _ => panic!("record not complete"),
        }
    }
    #[test]
    fn first_inner_error_and_original_values_survive_outer_mapping_and_cleanup() {
        let mirror = Mirror::new();
        {
            let mut attempt = Attempt::with_mirror(&mirror, 4103, 4103);
            attempt.child(4104);
            attempt.root(0x8000, 9);
            attempt.maximum_pages(17);
            assert_eq!(
                attempt.errno(Site::PrivateReplace, 12, Context::page(0x9000, 3)),
                12
            );
            assert_eq!(
                attempt.predicate(Site::PublishPrepared, 16, Context::NONE),
                16
            );
            attempt.copy_returned();
            attempt.returned(-12);
            let record = complete(&mirror, 0);
            assert_eq!(record.cause.site, Site::PrivateReplace);
            assert_eq!(record.cause.context.va, Some(0x9000));
            assert_eq!(record.returned, Some(-12));
            assert_eq!(record.cleanup, wire::CLEANUP_COPY_RETURNED);
        }
        let record = complete(&mirror, 0);
        assert_eq!(
            record.cleanup,
            wire::CLEANUP_COPY_RETURNED | wire::CLEANUP_CALLER_GUARD_DROPPED
        );
        assert_eq!(record.maximum_pages, Some(17));
    }
    #[test]
    fn success_does_not_claim_and_capacity_never_overwrites_first_records() {
        let mirror = Mirror::new();
        drop(Attempt::with_mirror(&mirror, 4103, 4103));
        assert_eq!(wire::decode(&mirror.bytes()).unwrap().claimed, 0);
        for _ in 0..wire::CAPACITY + 2 {
            let mut a = Attempt::with_mirror(&mirror, 4103, 4103);
            a.predicate(Site::ParentPermission, 16, Context::NONE);
            a.predicate(Site::PublishPrepared, 16, Context::NONE);
        }
        let snapshot = wire::decode(&mirror.bytes()).unwrap();
        assert_eq!(snapshot.claimed, 16);
        assert_eq!(snapshot.loss, 2);
        assert_eq!(complete(&mirror, 0).cause.site, Site::ParentPermission);
    }
}
