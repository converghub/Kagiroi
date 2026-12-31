//! Ownership of an unpublished process image and its atomic replacement.
//!
//! A task group holds at most one stage. Its owner may build it or nominate
//! a server using an exact execution binding and a pinned source. The table
//! serializes mutations, records completion and keeps publication private
//! until the owner swaps the image.

extern crate alloc;

use abi::proof::Digest256;
use alloc::vec::Vec;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum OwnImageErrorV1 {
    /// The caller owns no image, or none in the state asked (ENOENT).
    NoImage,
    /// The group already has one, or an operation holds it (EBUSY).
    Busy,
    /// The operation does not fit the image's state (EINVAL).
    State,
    /// The caller is not this image's builder (EPERM).
    Denied,
    /// No memory for the bookkeeping (ENOMEM).
    NoMemory,
}

/// Who changes and finishes an image.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum BuilderV1 {
    Owner,
    Server,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct ServerBuildOriginV1<B> {
    pub(crate) server: u32,
    pub(crate) server_generation: u64,
    pub(crate) root: u64,
    pub(crate) revision: u64,
    pub(crate) generation: u64,
    pub(crate) main_digest: Digest256,
    pub(crate) source: B,
}

impl<B> ServerBuildOriginV1<B> {
    pub(crate) fn bound_to(&self, server: u32, generation: u64) -> bool {
        (self.server, self.server_generation) == (server, generation)
    }
}

/// A validated immutable boot extent, compared by identity.
#[derive(Clone, Copy)]
pub(crate) struct PinnedBootBytesV1(pub(crate) &'static [u8]);

impl PartialEq for PinnedBootBytesV1 {
    fn eq(&self, other: &Self) -> bool {
        core::ptr::eq(self.0, other.0)
    }
}

impl Eq for PinnedBootBytesV1 {}

impl core::fmt::Debug for PinnedBootBytesV1 {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("PinnedBootBytesV1")
            .field("length", &self.0.len())
            .finish()
    }
}

/// The finished image's entry and stack pointer.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct FinishedV1 {
    pub(crate) entry: u64,
    pub(crate) stack: u64,
}

struct OwnImageEntryV1<S, B> {
    group: u32,
    owner: u32,
    builder: BuilderV1,
    ticket: u64,
    server_origin: Option<ServerBuildOriginV1<B>>,
    rung: bool,
    claimed: bool,
    stage: Option<S>,
    /// An operation holds the stage outside the lock.
    operating: bool,
    /// The owner exited while an operation held the stage.
    discard: bool,
    finished: Option<FinishedV1>,
    endorsed_image: Option<Digest256>,
}

/// An operation's hold on one image. The table takes it back.
#[must_use = "return the stage to the table"]
pub(crate) struct OwnOperationV1<S, B> {
    pub(crate) owner: u32,
    pub(crate) stage: S,
    pub(crate) server_origin: Option<ServerBuildOriginV1<B>>,
    pub(crate) finished: Option<FinishedV1>,
    pub(crate) endorsed_image: Option<Digest256>,
}

/// What a returned operation leaves to its caller.
#[must_use = "drop a discarded stage outside the table's lock"]
pub(crate) enum OwnReturnV1<S> {
    Kept,
    /// The owner exited meanwhile: drop the stage outside the lock.
    Discarded(S),
}

pub(crate) struct OwnImageTableV1<S, B> {
    entries: Vec<OwnImageEntryV1<S, B>>,
    next_ticket: u64,
}

impl<S, B: Copy + Eq> OwnImageTableV1<S, B> {
    pub(crate) const fn new() -> Self {
        Self {
            entries: Vec::new(),
            next_ticket: 1,
        }
    }

    fn entry_of(&mut self, owner: u32) -> Option<&mut OwnImageEntryV1<S, B>> {
        self.entries.iter_mut().find(|e| e.owner == owner)
    }

    /// BEGIN, first half: the group's one place, for `owner`, before its
    /// stage exists. The caller allocates the stage without this lock.
    pub(crate) fn reserve(
        &mut self,
        group: u32,
        owner: u32,
        builder: BuilderV1,
        server_origin: Option<ServerBuildOriginV1<B>>,
    ) -> Result<u64, OwnImageErrorV1> {
        if (builder == BuilderV1::Server) != server_origin.is_some() {
            return Err(OwnImageErrorV1::Denied);
        }
        if group == 0
            || owner == 0
            || self
                .entries
                .iter()
                .any(|e| e.group == group || e.owner == owner)
        {
            return Err(OwnImageErrorV1::Busy);
        }
        self.entries
            .try_reserve(1)
            .map_err(|_| OwnImageErrorV1::NoMemory)?;
        let ticket = if builder == BuilderV1::Server {
            let ticket = self.next_ticket;
            if ticket > i64::MAX as u64 {
                return Err(OwnImageErrorV1::State);
            }
            self.next_ticket += 1;
            ticket
        } else {
            0
        };
        self.entries.push(OwnImageEntryV1 {
            group,
            owner,
            builder,
            ticket,
            server_origin,
            rung: false,
            claimed: false,
            stage: None,
            operating: true,
            discard: false,
            finished: None,
            endorsed_image: None,
        });
        Ok(ticket)
    }

    /// BEGIN, second half. `Err` gives the stage back (the owner exited).
    pub(crate) fn install(&mut self, owner: u32, stage: S) -> Result<(), S> {
        let Some(index) = self.entries.iter().position(|e| e.owner == owner) else {
            return Err(stage);
        };
        let entry = &mut self.entries[index];
        if !entry.operating || entry.stage.is_some() || entry.discard {
            self.entries.remove(index);
            return Err(stage);
        }
        entry.stage = Some(stage);
        entry.operating = false;
        Ok(())
    }

    /// BEGIN failed to make its stage: free the place.
    pub(crate) fn unreserve(&mut self, owner: u32) {
        self.entries
            .retain(|e| !(e.owner == owner && e.operating && e.stage.is_none()));
    }

    fn hold(entry: &mut OwnImageEntryV1<S, B>) -> Result<OwnOperationV1<S, B>, OwnImageErrorV1> {
        if entry.operating {
            return Err(OwnImageErrorV1::Busy);
        }
        let stage = entry.stage.take().ok_or(OwnImageErrorV1::Busy)?;
        entry.operating = true;
        Ok(OwnOperationV1 {
            owner: entry.owner,
            stage,
            server_origin: entry.server_origin,
            finished: entry.finished,
            endorsed_image: entry.endorsed_image,
        })
    }

    /// The pending ticket is for this exact running image and bound server.
    pub(crate) fn admit_server_ring(
        &self,
        owner: u32,
        ticket: u64,
        origin: ServerBuildOriginV1<B>,
    ) -> Result<(), OwnImageErrorV1> {
        let entry = self
            .entries
            .iter()
            .find(|e| e.owner == owner)
            .ok_or(OwnImageErrorV1::NoImage)?;
        if ticket == 0 || entry.ticket != ticket || entry.server_origin != Some(origin) {
            return Err(OwnImageErrorV1::Denied);
        }
        if entry.rung || entry.operating || entry.discard || entry.stage.is_none() {
            return Err(OwnImageErrorV1::Busy);
        }
        Ok(())
    }

    /// Consumes this ticket for a ring only after the waiter was published.
    pub(crate) fn ring_server(
        &mut self,
        owner: u32,
        ticket: u64,
        origin: ServerBuildOriginV1<B>,
        record: impl FnOnce() -> Result<(), isize>,
    ) -> Result<Result<(), isize>, OwnImageErrorV1> {
        self.admit_server_ring(owner, ticket, origin)?;
        let entry = self.entry_of(owner).ok_or(OwnImageErrorV1::NoImage)?;
        let result = record();
        entry.rung = result.is_ok();
        Ok(result)
    }

    pub(crate) fn is_image_server(
        &self,
        owner: u32,
        ticket: u64,
        server: u32,
        generation: u64,
    ) -> bool {
        self.entries.iter().any(|entry| {
            entry.owner == owner
                && entry.ticket == ticket
                && entry
                    .server_origin
                    .is_some_and(|origin| origin.bound_to(server, generation))
        })
    }

    /// Claim the image of the thread the Kernel found waiting on the ring.
    pub(crate) fn claim_server(
        &mut self,
        waiter: u32,
        ticket: u64,
        origin: ServerBuildOriginV1<B>,
    ) -> Result<(), OwnImageErrorV1> {
        let entry = self.entry_of(waiter).ok_or(OwnImageErrorV1::NoImage)?;
        if entry.server_origin != Some(origin) || entry.ticket != ticket {
            return Err(OwnImageErrorV1::Denied);
        }
        if !entry.rung || entry.claimed || entry.operating || entry.discard || entry.stage.is_none()
        {
            return Err(OwnImageErrorV1::Busy);
        }
        entry.claimed = true;
        Ok(())
    }

    /// APPLY or FINISH by `by` on `owner`'s image: only its builder, only
    /// before FINISH.
    pub(crate) fn take_build(
        &mut self,
        owner: u32,
        by: BuilderV1,
        ticket: u64,
    ) -> Result<OwnOperationV1<S, B>, OwnImageErrorV1> {
        let entry = self.entry_of(owner).ok_or(OwnImageErrorV1::NoImage)?;
        Self::admit_build(entry, by, ticket)?;
        Self::hold(entry)
    }

    fn admit_build(
        entry: &OwnImageEntryV1<S, B>,
        by: BuilderV1,
        ticket: u64,
    ) -> Result<(), OwnImageErrorV1> {
        if entry.builder != by
            || entry.ticket != ticket
            || (by == BuilderV1::Server && !entry.claimed)
        {
            return Err(OwnImageErrorV1::Denied);
        }
        if entry.finished.is_some() {
            return Err(OwnImageErrorV1::State);
        }
        Ok(())
    }

    /// The swap, by the owner: a finished image.
    pub(crate) fn take_swap(
        &mut self,
        owner: u32,
    ) -> Result<OwnOperationV1<S, B>, OwnImageErrorV1> {
        let entry = self.entry_of(owner).ok_or(OwnImageErrorV1::State)?;
        if entry.finished.is_none() {
            return Err(OwnImageErrorV1::State);
        }
        Self::hold(entry)
    }

    /// Whether `owner` holds a finished image of its own building that
    /// `serves` the process another thread goes on as.
    pub(crate) fn inheritable(
        &self,
        owner: u32,
        serves: impl Fn(&S) -> bool,
    ) -> Result<(), OwnImageErrorV1> {
        let entry = self
            .entries
            .iter()
            .find(|e| e.owner == owner && e.finished.is_some())
            .ok_or(OwnImageErrorV1::State)?;
        // A server built and endorsed its image for one waiting thread.
        if entry.builder != BuilderV1::Owner
            || entry.operating
            || entry.discard
            || !entry.stage.as_ref().is_some_and(serves)
        {
            return Err(OwnImageErrorV1::Busy);
        }
        Ok(())
    }

    /// `successor` owns `owner`'s finished image from here.
    pub(crate) fn succeed(
        &mut self,
        owner: u32,
        successor: u32,
        serves: impl Fn(&S) -> bool,
    ) -> Result<(), OwnImageErrorV1> {
        self.inheritable(owner, serves)?;
        self.entry_of(owner).ok_or(OwnImageErrorV1::NoImage)?.owner = successor;
        Ok(())
    }

    /// The operation is over; `finished` is what FINISH set (None keeps).
    pub(crate) fn put_back(
        &mut self,
        operation: OwnOperationV1<S, B>,
        finished: Option<FinishedV1>,
    ) -> OwnReturnV1<S> {
        let OwnOperationV1 { owner, stage, .. } = operation;
        let Some(index) = self
            .entries
            .iter()
            .position(|e| e.owner == owner && e.operating)
        else {
            return OwnReturnV1::Discarded(stage);
        };
        if self.entries[index].discard {
            self.entries.remove(index);
            return OwnReturnV1::Discarded(stage);
        }
        let entry = &mut self.entries[index];
        if finished.is_some() {
            entry.finished = finished;
        }
        entry.stage = Some(stage);
        entry.operating = false;
        OwnReturnV1::Kept
    }

    /// The swap consumed the image held by `owner`'s operation (committed,
    /// or destroyed by a refusal before its selector).
    pub(crate) fn finish_swap(&mut self, owner: u32) {
        self.entries.retain(|e| !(e.owner == owner && e.operating));
    }

    /// ABORT or the owner's exit: the stage to drop outside the lock. An
    /// operation in progress drops it when it returns.
    pub(crate) fn remove_owner(&mut self, owner: u32) -> Result<Option<S>, OwnImageErrorV1> {
        let index = self
            .entries
            .iter()
            .position(|e| e.owner == owner)
            .ok_or(OwnImageErrorV1::NoImage)?;
        if self.entries[index].operating {
            self.entries[index].discard = true;
            return Ok(None);
        }
        Ok(self.entries.remove(index).stage)
    }

    #[cfg(test)]
    pub(crate) fn owns(&self, owner: u32) -> bool {
        self.entries.iter().any(|e| e.owner == owner)
    }

    /// The bound server endorses `owner`'s finished image it built.
    pub(crate) fn endorse(
        &mut self,
        owner: u32,
        ticket: u64,
        image: Digest256,
    ) -> Result<(), OwnImageErrorV1> {
        let entry = self.entry_of(owner).ok_or(OwnImageErrorV1::NoImage)?;
        if entry.builder != BuilderV1::Server || entry.finished.is_none() {
            return Err(OwnImageErrorV1::NoImage);
        }
        if entry.ticket != ticket
            || !entry.claimed
            || entry
                .server_origin
                .is_none_or(|origin| origin.main_digest != image)
        {
            return Err(OwnImageErrorV1::Denied);
        }
        if entry.operating || entry.endorsed_image.is_some() {
            return Err(OwnImageErrorV1::Busy);
        }
        entry.endorsed_image = Some(image);
        Ok(())
    }
}

/// Completed swaps in publication order. A swap reserves its place before
/// its selector and fills it after; one that finds no place retries, so a
/// committed swap is never left unrecorded.
pub(crate) struct SwappedRecordsV1<R, const N: usize> {
    ring: [Option<(u64, R)>; N],
    head: usize,
    len: usize,
    reserved: usize,
    next_sequence: u64,
    delivering: Option<u64>,
}

impl<R: Copy, const N: usize> SwappedRecordsV1<R, N> {
    pub(crate) const fn new() -> Self {
        Self {
            ring: [const { None }; N],
            head: 0,
            len: 0,
            reserved: 0,
            next_sequence: 1,
            delivering: None,
        }
    }

    pub(crate) fn reserve(&mut self) -> bool {
        if self.len + self.reserved >= N {
            return false;
        }
        self.reserved += 1;
        true
    }

    /// The swap did not commit.
    pub(crate) fn unreserve(&mut self) {
        self.reserved = self.reserved.checked_sub(1).expect("reserved record");
    }

    /// The committed swap's record, numbered by `record`'s argument (one
    /// more for each, never zero), into the place it reserved.
    pub(crate) fn fill(&mut self, record: impl FnOnce(u64) -> R) {
        self.unreserve();
        let sequence = self.next_sequence;
        self.next_sequence = sequence.checked_add(1).expect("record sequence");
        let at = (self.head + self.len) % N;
        self.ring[at] = Some((sequence, record(sequence)));
        self.len += 1;
    }

    fn oldest(&self) -> Option<(u64, R)> {
        (self.len != 0).then(|| self.ring[self.head]).flatten()
    }

    /// Take sole custody of the next record while its user copy runs unlocked.
    pub(crate) fn claim_oldest(&mut self) -> Option<(u64, R)> {
        if self.delivering.is_some() {
            return None;
        }
        let record = self.oldest()?;
        self.delivering = Some(record.0);
        Some(record)
    }

    pub(crate) fn finish_delivery(&mut self, sequence: u64, delivered: bool) -> bool {
        if self.delivering != Some(sequence) {
            return false;
        }
        self.delivering = None;
        !delivered || self.remove_oldest(sequence)
    }

    /// Remove the oldest record if it is still `sequence` (taken once).
    fn remove_oldest(&mut self, sequence: u64) -> bool {
        if !self.oldest().is_some_and(|(s, _)| s == sequence) {
            return false;
        }
        self.ring[self.head] = None;
        self.head = (self.head + 1) % N;
        self.len -= 1;
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const DONE: FinishedV1 = FinishedV1 {
        entry: 0x40_0000,
        stack: 0x7fff_f000,
    };
    static MAIN: [u8; 4] = *b"main";
    static DIFFERENT_EXTENT: [u8; 4] = *b"main";

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    struct BuildSource {
        bytes: PinnedBootBytesV1,
        slot: u32,
    }

    type BuildOrigin = ServerBuildOriginV1<BuildSource>;
    const BUILD_ORIGIN: BuildOrigin = BuildOrigin {
        server: 4103,
        server_generation: 2,
        root: 0x5000,
        revision: 7,
        generation: 8,
        main_digest: IMAGE,
        source: BuildSource {
            bytes: PinnedBootBytesV1(&MAIN),
            slot: 42,
        },
    };

    fn table() -> OwnImageTableV1<u32, BuildSource> {
        OwnImageTableV1::new()
    }

    fn begun(
        t: &mut OwnImageTableV1<u32, BuildSource>,
        group: u32,
        owner: u32,
        builder: BuilderV1,
    ) -> u64 {
        let origin = (builder == BuilderV1::Server).then_some(BUILD_ORIGIN);
        let ticket = t.reserve(group, owner, builder, origin).unwrap();
        t.install(owner, owner * 10).unwrap();
        ticket
    }

    #[test]
    fn a_build_ticket_stays_with_the_original_server_and_running_image() {
        let mut t = table();
        let ticket = begun(&mut t, 4200, 4200, BuilderV1::Server);
        assert_eq!(t.admit_server_ring(4200, ticket, BUILD_ORIGIN), Ok(()));
        for origin in [
            BuildOrigin {
                generation: 9,
                ..BUILD_ORIGIN
            },
            BuildOrigin {
                revision: 9,
                ..BUILD_ORIGIN
            },
            BuildOrigin {
                root: 0x9000,
                ..BUILD_ORIGIN
            },
            BuildOrigin {
                server: 8199,
                ..BUILD_ORIGIN
            },
            BuildOrigin {
                server_generation: 3,
                ..BUILD_ORIGIN
            },
            BuildOrigin {
                main_digest: OTHER_IMAGE,
                ..BUILD_ORIGIN
            },
            BuildOrigin {
                source: BuildSource {
                    bytes: PinnedBootBytesV1(&DIFFERENT_EXTENT),
                    ..BUILD_ORIGIN.source
                },
                ..BUILD_ORIGIN
            },
            BuildOrigin {
                source: BuildSource {
                    slot: 43,
                    ..BUILD_ORIGIN.source
                },
                ..BUILD_ORIGIN
            },
        ] {
            assert_eq!(
                t.admit_server_ring(4200, ticket, origin),
                Err(OwnImageErrorV1::Denied)
            );
        }
        assert!(t.is_image_server(
            4200,
            ticket,
            BUILD_ORIGIN.server,
            BUILD_ORIGIN.server_generation
        ));
        assert!(!t.is_image_server(4200, ticket, 8199, BUILD_ORIGIN.server_generation));
        assert_eq!(
            t.ring_server(4200, ticket, BUILD_ORIGIN, || Err(-abi::errno::EAGAIN)),
            Ok(Err(-abi::errno::EAGAIN))
        );
        t.ring_server(4200, ticket, BUILD_ORIGIN, || Ok(()))
            .unwrap()
            .unwrap();
        assert_eq!(
            t.ring_server(4200, ticket, BUILD_ORIGIN, || panic!("ticket replay")),
            Err(OwnImageErrorV1::Busy)
        );
        t.claim_server(4200, ticket, BUILD_ORIGIN).unwrap();
        assert_eq!(
            t.admit_server_ring(4200, ticket, BUILD_ORIGIN),
            Err(OwnImageErrorV1::Busy)
        );
    }

    const IMAGE: Digest256 = Digest256::from_bytes([0x41; 32]);
    const OTHER_IMAGE: Digest256 = Digest256::from_bytes([0x42; 32]);

    fn finish(t: &mut OwnImageTableV1<u32, BuildSource>, owner: u32, by: BuilderV1, ticket: u64) {
        let op = t.take_build(owner, by, ticket).unwrap();
        assert!(matches!(t.put_back(op, Some(DONE)), OwnReturnV1::Kept));
    }

    #[test]
    fn a_group_holds_one_image_and_only_its_builder_changes_it() {
        let mut t = table();
        begun(&mut t, 10, 11, BuilderV1::Owner);
        assert_eq!(
            t.reserve(10, 12, BuilderV1::Owner, None),
            Err(OwnImageErrorV1::Busy)
        );
        // Another thread of the group, and another process, reach nothing.
        assert_eq!(
            t.take_build(12, BuilderV1::Owner, 0).err(),
            Some(OwnImageErrorV1::NoImage)
        );
        assert_eq!(t.remove_owner(12), Err(OwnImageErrorV1::NoImage));
        // The server cannot touch an image its owner builds.
        assert_eq!(
            t.take_build(11, BuilderV1::Server, 1).err(),
            Some(OwnImageErrorV1::Denied)
        );
        let op = t.take_build(11, BuilderV1::Owner, 0).unwrap();
        assert_eq!(op.stage, 110);
        assert_eq!(
            t.take_build(11, BuilderV1::Owner, 0).err(),
            Some(OwnImageErrorV1::Busy)
        );
        assert!(matches!(t.put_back(op, None), OwnReturnV1::Kept));
        assert_eq!(t.take_swap(11).err(), Some(OwnImageErrorV1::State));
        finish(&mut t, 11, BuilderV1::Owner, 0);
        // Nothing changes a finished image.
        assert_eq!(
            t.take_build(11, BuilderV1::Owner, 0).err(),
            Some(OwnImageErrorV1::State)
        );
        assert_eq!(t.remove_owner(11), Ok(Some(110)));
        assert!(!t.owns(11));
        t.reserve(10, 12, BuilderV1::Owner, None).unwrap();
    }

    #[test]
    fn a_finished_image_passes_once_to_the_thread_it_was_built_for() {
        let mut t = table();
        begun(&mut t, 10, 11, BuilderV1::Owner);
        let for_ten = |stage: &u32| *stage == 110;
        assert_eq!(t.succeed(11, 10, for_ten), Err(OwnImageErrorV1::State));
        finish(&mut t, 11, BuilderV1::Owner, 0);
        assert_eq!(t.succeed(11, 10, |_| false), Err(OwnImageErrorV1::Busy));
        assert_eq!(t.succeed(12, 10, for_ten), Err(OwnImageErrorV1::State));
        let op = t.take_swap(11).unwrap();
        assert_eq!(t.inheritable(11, for_ten), Err(OwnImageErrorV1::Busy));
        assert!(matches!(t.put_back(op, None), OwnReturnV1::Kept));
        assert_eq!(t.inheritable(11, for_ten), Ok(()));
        assert_eq!(t.succeed(11, 10, for_ten), Ok(()));
        // The thread that built it ends without discarding it.
        assert_eq!(t.remove_owner(11), Err(OwnImageErrorV1::NoImage));
        assert!(t.owns(10));
        assert_eq!(t.take_swap(10).unwrap().stage, 110);
    }

    #[test]
    fn a_server_builds_for_one_thread_and_no_other_takes_its_image() {
        let mut t = table();
        let ticket = begun(&mut t, 20, 21, BuilderV1::Server);
        t.ring_server(21, ticket, BUILD_ORIGIN, || Ok(()))
            .unwrap()
            .unwrap();
        t.claim_server(21, ticket, BUILD_ORIGIN).unwrap();
        finish(&mut t, 21, BuilderV1::Server, ticket);
        assert_eq!(t.succeed(21, 20, |_| true), Err(OwnImageErrorV1::Busy));
        assert!(t.owns(21));
    }

    #[test]
    fn a_server_built_image_is_changed_only_by_the_server_and_endorsed_only_finished() {
        let mut t = table();
        let ticket = begun(&mut t, 20, 21, BuilderV1::Server);
        t.ring_server(21, ticket, BUILD_ORIGIN, || Ok(()))
            .unwrap()
            .unwrap();
        t.claim_server(21, ticket, BUILD_ORIGIN).unwrap();
        assert_eq!(
            t.take_build(21, BuilderV1::Owner, 0).err(),
            Some(OwnImageErrorV1::Denied),
            "the owner neither changes nor finishes it"
        );
        assert_eq!(
            t.endorse(21, ticket, IMAGE),
            Err(OwnImageErrorV1::NoImage),
            "unfinished"
        );
        finish(&mut t, 21, BuilderV1::Server, ticket);
        assert_eq!(
            t.take_build(21, BuilderV1::Server, ticket).err(),
            Some(OwnImageErrorV1::State)
        );
        assert_eq!(
            t.endorse(21, ticket, OTHER_IMAGE),
            Err(OwnImageErrorV1::Denied)
        );
        t.endorse(21, ticket, IMAGE).unwrap();
        let op = t.take_swap(21).unwrap();
        assert_eq!(op.endorsed_image, Some(IMAGE));
        // A refused swap returns the image unchanged, endorsement and all.
        let _ = t.put_back(op, None);
        assert_eq!(t.take_swap(21).unwrap().endorsed_image, Some(IMAGE));
    }

    #[test]
    fn an_image_its_owner_built_never_takes_an_endorsement() {
        let mut t = table();
        begun(&mut t, 30, 31, BuilderV1::Owner);
        finish(&mut t, 31, BuilderV1::Owner, 0);
        assert_eq!(t.endorse(31, 1, IMAGE), Err(OwnImageErrorV1::NoImage));
        assert!(t.take_swap(31).unwrap().endorsed_image.is_none());
    }

    #[test]
    fn an_owner_exit_during_an_operation_discards_the_stage_on_its_return() {
        let mut t = table();
        let ticket = begun(&mut t, 50, 51, BuilderV1::Server);
        t.ring_server(51, ticket, BUILD_ORIGIN, || Ok(()))
            .unwrap()
            .unwrap();
        t.claim_server(51, ticket, BUILD_ORIGIN).unwrap();
        let op = t.take_build(51, BuilderV1::Server, ticket).unwrap();
        assert_eq!(t.remove_owner(51), Ok(None));
        assert!(matches!(
            t.put_back(op, Some(DONE)),
            OwnReturnV1::Discarded(510)
        ));
        assert!(!t.owns(51));
        // An exit before BEGIN installed its stage refuses the install.
        t.reserve(50, 52, BuilderV1::Owner, None).unwrap();
        assert_eq!(t.remove_owner(52), Ok(None));
        assert_eq!(t.install(52, 9), Err(9));
        assert!(!t.owns(52));
        // The swap consumed an image: nothing remains to abort.
        begun(&mut t, 50, 53, BuilderV1::Owner);
        finish(&mut t, 53, BuilderV1::Owner, 0);
        let op = t.take_swap(53).unwrap();
        assert_eq!(op.stage, 530);
        t.finish_swap(53);
        assert!(!t.owns(53));
        assert_eq!(t.remove_owner(53), Err(OwnImageErrorV1::NoImage));
        t.reserve(50, 53, BuilderV1::Owner, None).unwrap();
    }

    #[test]
    fn a_swap_holds_its_image_against_every_other_operation() {
        let mut t = table();
        let ticket = begun(&mut t, 60, 61, BuilderV1::Server);
        t.ring_server(61, ticket, BUILD_ORIGIN, || Ok(()))
            .unwrap()
            .unwrap();
        t.claim_server(61, ticket, BUILD_ORIGIN).unwrap();
        finish(&mut t, 61, BuilderV1::Server, ticket);
        let op = t.take_swap(61).unwrap();
        // While the swap holds it: no second swap, no endorsement, no build.
        assert_eq!(t.take_swap(61).err(), Some(OwnImageErrorV1::Busy));
        assert_eq!(t.endorse(61, ticket, IMAGE), Err(OwnImageErrorV1::Busy));
        assert_eq!(
            t.take_build(61, BuilderV1::Server, ticket).err(),
            Some(OwnImageErrorV1::State)
        );
        // An exit meanwhile: the refused swap's return drops the stage.
        assert_eq!(t.remove_owner(61), Ok(None));
        assert!(matches!(t.put_back(op, None), OwnReturnV1::Discarded(610)));
        assert!(!t.owns(61));
    }

    #[test]
    fn only_the_ringing_owner_can_claim_this_begin() {
        let mut t = table();
        let owner_ticket = begun(&mut t, 70, 71, BuilderV1::Server);
        let other_ticket = begun(&mut t, 80, 81, BuilderV1::Server);
        assert_ne!(owner_ticket, other_ticket);
        assert_eq!(
            t.claim_server(81, owner_ticket, BUILD_ORIGIN),
            Err(OwnImageErrorV1::Denied)
        );
        assert_eq!(
            t.take_build(71, BuilderV1::Server, owner_ticket).err(),
            Some(OwnImageErrorV1::Denied),
        );
        t.ring_server(71, owner_ticket, BUILD_ORIGIN, || Ok(()))
            .unwrap()
            .unwrap();
        t.claim_server(71, owner_ticket, BUILD_ORIGIN).unwrap();
        assert_eq!(
            t.claim_server(71, owner_ticket, BUILD_ORIGIN),
            Err(OwnImageErrorV1::Busy)
        );
        assert_eq!(t.remove_owner(71), Ok(Some(710)));

        let next_ticket = begun(&mut t, 70, 71, BuilderV1::Server);
        assert_ne!(owner_ticket, next_ticket);
        assert_eq!(
            t.claim_server(71, owner_ticket, BUILD_ORIGIN),
            Err(OwnImageErrorV1::Denied)
        );
        t.ring_server(71, next_ticket, BUILD_ORIGIN, || Ok(()))
            .unwrap()
            .unwrap();
        t.claim_server(71, next_ticket, BUILD_ORIGIN).unwrap();
        assert_eq!(
            t.take_build(71, BuilderV1::Server, owner_ticket).err(),
            Some(OwnImageErrorV1::Denied),
        );
        finish(&mut t, 71, BuilderV1::Server, next_ticket);
        assert_eq!(
            t.endorse(71, owner_ticket, IMAGE),
            Err(OwnImageErrorV1::Denied),
        );
        assert!(t.take_swap(71).unwrap().endorsed_image.is_none());
    }

    #[test]
    fn a_swapped_record_is_claimed_once_and_a_failed_reply_leaves_it_available() {
        let mut records = SwappedRecordsV1::<u64, 2>::new();
        assert!(records.reserve());
        records.fill(|sequence| sequence * 10);
        assert_eq!(records.claim_oldest(), Some((1, 10)));
        assert_eq!(records.claim_oldest(), None);
        assert!(!records.finish_delivery(2, true));
        assert!(records.finish_delivery(1, false));
        assert_eq!(records.claim_oldest(), Some((1, 10)));
        assert!(records.finish_delivery(1, true));
        assert_eq!(records.claim_oldest(), None);
    }

    #[test]
    fn swapped_records_keep_order_and_a_full_ring_refuses_the_next_swap() {
        let mut r = SwappedRecordsV1::<u64, 2>::new();
        assert!(r.oldest().is_none());
        assert!(r.reserve() && r.reserve());
        assert!(!r.reserve(), "two places reserved: a third swap retries");
        r.unreserve();
        r.fill(|sequence| sequence * 10);
        assert!(r.reserve());
        r.fill(|sequence| sequence * 10);
        assert!(!r.reserve(), "two records not taken: full");
        assert_eq!(r.oldest(), Some((1, 10)));
        assert!(!r.remove_oldest(2), "only the oldest, by its number");
        assert!(r.remove_oldest(1));
        assert!(!r.remove_oldest(1), "taken once");
        assert_eq!(r.oldest(), Some((2, 20)));
        assert!(r.reserve());
        r.fill(|sequence| sequence * 10);
        assert!(r.remove_oldest(2));
        assert_eq!(r.oldest(), Some((3, 30)));
        assert!(r.remove_oldest(3));
        assert!(r.oldest().is_none());
    }
}
