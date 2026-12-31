//! Copy a protected channel's payload and report its exact FD publications.
use super::bell::End;
use super::channel::{
    Channel, Charge, Named, Names, ReceiveFailure, ReceiveRequest, Refusal, Taken,
};
use crate::memory::io_copy::{self, IoCopyError};
use crate::proc::descriptor_table::{
    DescriptorPublication, DescriptorTable, DetachedEntry, TableEntry, Transfer,
};
use crate::sync::Mutex;
use abi::channel as wire;
use alloc::{sync::Arc, vec::Vec};

const NR: usize = abi::syscall::SYS_EXO_CHANNEL_V1;

pub(crate) const fn refusal(error: Refusal) -> isize {
    match error {
        Refusal::Right => -abi::errno::EBADF,
        Refusal::WouldBlock | Refusal::Changed => -abi::poll_arm::WOULD_BLOCK_V1,
        Refusal::PeerGone => -abi::errno::EPIPE,
        Refusal::Fault => -abi::errno::EFAULT,
        Refusal::TooLong => -abi::errno::EINVAL,
        Refusal::Quota => -abi::errno::ENOBUFS,
        Refusal::Exists => -abi::errno::EEXIST,
        Refusal::Denied => -abi::errno::EACCES,
        Refusal::Cycle => -abi::errno::ELOOP,
    }
}

pub(crate) fn make_channel<T: Clone, S: Clone>(
    leader: u32,
    capacities: [u64; 2],
    rights: [u8; 2],
    records: usize,
    creator: impl FnOnce() -> ([Option<S>; 2], Option<(u32, u32)>),
    service: Option<u32>,
    maker: Option<u64>,
) -> Result<Arc<Channel<T, S>>, isize> {
    let charge = Charge::take(
        leader,
        capacities[0] + capacities[1],
        wire::GROUP_CHANNELS_V1,
        wire::GROUP_BYTES_V1,
    )
    .map_err(refusal)?;
    let (creators, private) = creator();
    Arc::try_new(
        Channel::with_records(
            capacities.map(|n| n as usize),
            rights,
            records,
            creators,
            private,
            Some(charge),
        )
        .map_err(refusal)?
        .reaching(service)
        .made_in(maker),
    )
    .map_err(|_| -abi::errno::ENOMEM)
}

/// An opaque key takes the domain the caller's authority resolved.
pub(crate) fn name_key(
    scope: Option<abi::linux_workspace::WorkspaceIdentity>,
    raw: &[u8],
) -> Result<Vec<u8>, isize> {
    let mut key = Vec::new();
    key.try_reserve_exact(1 + 4 + 4 + 8 + raw.len())
        .map_err(|_| -abi::errno::ENOMEM)?;
    if let Some(scope) = scope {
        key.push(1);
        key.extend_from_slice(&scope.root_pid.to_le_bytes());
        key.extend_from_slice(&scope.fs_namespace.to_le_bytes());
        key.extend_from_slice(&scope.generation.to_le_bytes());
    } else {
        key.push(0);
    }
    key.extend_from_slice(raw);
    Ok(key)
}

/// Retain only the holder's offered rights. A refused publication drops
/// its charge and end after the name table is unlocked.
pub(crate) fn publish_name<T: Clone, S: Clone>(
    names: &Mutex<Names<T, S>>,
    channel: Arc<Channel<T, S>>,
    owner: End,
    flags: u64,
    key: impl FnOnce() -> Result<Vec<u8>, isize>,
    publisher: impl FnOnce() -> (Option<S>, u32),
) -> Result<(), isize> {
    let peer = flags & wire::PUBLISH_PEER_V1 != 0;
    let named_end = if peer { owner.peer() } else { owner };
    if u64::from(channel.rights_of(named_end)) != flags & wire::RIGHTS_V1 {
        return Err(-abi::errno::EINVAL);
    }
    let key = key()?;
    let publisher = publisher();
    let charge = Charge::take_name(
        publisher.1,
        key.len() as u64,
        wire::GROUP_NAMES_V1,
        wire::GROUP_NAME_BYTES_V1,
    )
    .map_err(refusal)?;
    let named = Named::new(
        channel,
        owner,
        peer,
        flags & wire::PUBLISH_HOLD_V1 != 0,
        publisher,
        Some(charge),
    );
    let result = names.lock().publish(key, named);
    result.map_err(|(error, _)| refusal(error))
}

pub(crate) struct NamedEnd<T, S> {
    pub(crate) channel: Arc<Channel<T, S>>,
    pub(crate) end: End,
    pub(crate) rights: u8,
    pub(crate) publisher: Option<S>,
    pub(crate) group: u32,
}

pub(crate) fn lookup_name<T: Clone, S: Clone>(
    names: &Mutex<Names<T, S>>,
    key: &[u8],
    opening: bool,
) -> Result<NamedEnd<T, S>, isize> {
    let names = names.lock();
    let named = names.get(key).ok_or(-abi::errno::ENOENT)?;
    if opening {
        named.opens().map_err(refusal)?;
    }
    Ok(NamedEnd {
        channel: named.channel.clone(),
        end: named.end,
        rights: named.rights,
        publisher: named.publisher.clone(),
        group: named.group,
    })
}

pub(crate) fn prepare_pair_output(
    destination: u64,
) -> Result<crate::arch::aarch64::usermode::copy::PreparedUserWriteV1, isize> {
    crate::arch::aarch64::usermode::copy::prepare_unlocked_user_write(destination, 8).map_err(
        |failure| {
            failure.record_external_efault_for_syscall(
                abi::execution_rejection::Site::UnlockedSyscallCopyOut,
                NR,
            );
            -abi::errno::EFAULT
        },
    )
}

pub(crate) fn copy_offer(address: u64) -> Result<wire::OfferV1, isize> {
    let mut raw = [0u8; wire::OFFER_BYTES_V1];
    io_copy::read_current(NR, address, &mut raw)?;
    // SAFETY: plain repr(C) integers, any bit pattern.
    let request = unsafe { core::ptr::read_unaligned(raw.as_ptr().cast::<wire::OfferV1>()) };
    if !request.check() {
        return Err(-abi::errno::EINVAL);
    }
    Ok(request)
}

pub(crate) fn copy_offer_payload<'a, T: Clone, S: Clone>(
    request: &wire::OfferV1,
    target: &Channel<T, S>,
    end: End,
    rights: u8,
    buffer: &'a mut [u8; wire::MAX_OFFER_BYTES_V1 as usize],
) -> Result<&'a [u8], isize> {
    if rights & super::channel::SEND == 0 || !target.takes_records() {
        return Err(-abi::errno::EPIPE);
    }
    let bytes = &mut buffer[..request.length as usize];
    if !bytes.is_empty() {
        io_copy::read_current(NR, request.bytes, bytes)?;
    }
    target
        .send_plan(end, bytes.len() as u64, true, true)
        .map_err(refusal)?;
    Ok(bytes)
}

/// Publish the offered end only after the caller owns its peer. Reclaim the
/// exact publication on refusal, preserving any later reuse of its number.
#[allow(clippy::too_many_arguments)]
pub(crate) fn publish_offer<T: TableEntry, S: Clone, const FIRST: i32>(
    target: &Channel<T, S>,
    end: End,
    bytes: &[u8],
    table: &Mutex<DescriptorTable<T, FIRST>>,
    published: DescriptorPublication,
    replaced: Option<DetachedEntry<T>>,
    closed: impl FnOnce(&T),
    theirs: T,
    hold: impl FnOnce(&T),
    channel_of: impl Fn(&T) -> Option<&Arc<Channel<T, S>>>,
) -> Result<isize, isize> {
    hold(&theirs);
    match target.send_acyclic(
        end,
        bytes,
        true,
        Some((alloc::vec![theirs], None)),
        channel_of,
    ) {
        Ok((_, wake)) => {
            DetachedEntry::finish_replacement(replaced, None, closed);
            T::wake(wake);
            Ok(published.number as isize)
        }
        Err((error, back)) => {
            release_objects(back.unwrap_or_default());
            let restore = replaced.as_ref().map(|entry| entry.entry().clone());
            let removed = table
                .lock()
                .rollback(published, restore)
                .map(DetachedEntry::new);
            DetachedEntry::finish_replacement(replaced, removed, closed);
            Err(refusal(error))
        }
    }
}

pub(crate) struct Send {
    pub(crate) address: u64,
    pub(crate) length: u64,
    pub(crate) all: bool,
    pub(crate) record: bool,
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn send<T: TableEntry, S: Clone>(
    channel: &Channel<T, S>,
    end: End,
    request: Send,
    collect: impl FnOnce() -> Result<(Vec<T>, Option<S>), isize>,
    hold: impl Fn(&T),
    channel_of: impl Fn(&T) -> Option<&Arc<Channel<T, S>>>,
    refusal: impl Fn(Refusal) -> isize,
) -> Result<isize, isize> {
    let Send {
        address,
        length,
        all,
        record,
    } = request;
    // Allocate and copy no more than the room in the peer's queue.
    let take = channel
        .send_plan(end, length, all, record)
        .map_err(&refusal)?;
    let (objects, stamp) = collect()?;
    let mut bytes = Vec::new();
    bytes
        .try_reserve_exact(take)
        .map_err(|_| -abi::errno::ENOMEM)?;
    bytes.resize(take, 0);
    if take != 0 {
        io_copy::read_current(NR, address, &mut bytes)?;
    }
    // Queued descriptors hold what they name until the record is consumed.
    objects.iter().for_each(hold);
    match channel.send_acyclic(
        end,
        &bytes,
        all,
        record.then_some((objects, stamp)),
        channel_of,
    ) {
        Ok((sent, wake)) => {
            T::wake(wake);
            Ok(sent as isize)
        }
        Err((error, back)) => {
            let mut wake = Vec::new();
            for entry in back.unwrap_or_default() {
                wake.extend(entry.released());
            }
            T::wake(wake);
            Err(refusal(error))
        }
    }
}

pub(crate) fn receive<T: Clone, S: Clone>(
    channel: &Channel<T, S>,
    end: End,
    request: ReceiveRequest,
    buffer: u64,
    admit: impl FnMut(&[T]) -> Result<(), isize>,
    refusal: impl FnOnce(Refusal) -> isize,
) -> Result<Taken<T, S>, isize> {
    channel
        .recv_checked(end, request, admit, || {
            let output = prepare_output(buffer, request.len)?;
            Ok(move |bytes: &[u8]| match output {
                Some(output) => output.copy_prefix(bytes),
                None => Ok(()),
            })
        })
        .map_err(|error| match error {
            ReceiveFailure::Admission(errno) => errno,
            ReceiveFailure::Queue(error) => refusal(error),
        })
}

fn prepare_output(
    at: u64,
    length: usize,
) -> Result<Option<crate::arch::aarch64::usermode::copy::PreparedUserWriteV1>, isize> {
    if length == 0 {
        return Ok(None);
    }
    // A peer writer can close this admission briefly. Wait without
    // holding the channel, process state or a user-memory admission.
    io_copy::retry_for_current(|| {
        crate::arch::aarch64::usermode::copy::prepare_unlocked_user_write(at, length)
            .map_err(io_copy::copy_failure)
    })
    .map(Some)
    .map_err(IoCopyError::errno)
}

/// Descriptor slots reserved before the received bytes leave the channel.
pub(crate) struct ReceivePublications<T> {
    held: Vec<T>,
    // Keep the actual receipt intact. The tag belongs to the wire copy only.
    published: Vec<(DescriptorPublication, bool)>,
}

impl<T: TableEntry> ReceivePublications<T> {
    pub(crate) fn new() -> Self {
        Self {
            held: Vec::new(),
            published: Vec::new(),
        }
    }

    pub(crate) fn reserve(&mut self, count: usize, peek: bool) -> Result<(), isize> {
        if !peek {
            self.held
                .try_reserve_exact(count)
                .map_err(|_| -abi::errno::ENOMEM)?;
        }
        self.published
            .try_reserve_exact(count)
            .map_err(|_| -abi::errno::ENOMEM)
    }

    /// Publish transferred descriptors and release queue holders exactly once.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn deliver<S: Clone, const FIRST: i32>(
        mut self,
        taken: Taken<T, S>,
        room: usize,
        peek: bool,
        info: u64,
        seen_by: impl FnOnce(&S) -> [u32; 3],
        publish: impl FnOnce(&mut Self, Vec<T>) -> Arc<Mutex<DescriptorTable<T, FIRST>>>,
    ) -> Result<isize, isize> {
        T::wake(taken.wake);
        let mut answer = wire::RecvInfoV1 {
            record: taken.record.unwrap_or(0),
            flags: if taken.record.is_some() {
                wire::RECV_RECORD_V1
            } else {
                0
            },
            ..wire::RecvInfoV1::default()
        };
        if let Some(stamp) = &taken.stamp {
            [answer.pid, answer.uid, answer.gid] = seen_by(stamp);
            answer.flags |= wire::RECV_STAMPED_V1;
        }
        let mut objects = taken.objects;
        if objects.len() > room {
            answer.flags |= wire::RECV_DROPPED_V1;
            let rest = objects.drain(room..);
            if !peek {
                release_objects(rest);
            }
        }
        let requested = objects.len();
        let table = publish(&mut self, objects);
        // The table may have run out of numbers before the caller's buffer.
        if self.published.len() < requested {
            answer.flags |= wire::RECV_DROPPED_V1;
        }
        self.report(&table, info, answer)
            .map(|()| taken.count as isize)
    }

    /// Retain the record's old holds until its entries have been installed.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn install<const FIRST: i32>(
        &mut self,
        table: &mut DescriptorTable<T, FIRST>,
        entries: Vec<T>,
        peek: bool,
        marked: bool,
        groups: bool,
        native_allowed: bool,
        prepare: impl FnMut(&mut T) -> Transfer,
    ) {
        // Reserve covered the complete remaining prefix, including any
        // entries that cannot be installed. A peek never takes queue holds.
        if !peek {
            self.held.extend(entries.iter().cloned());
        }
        table.publish_transfers(
            entries,
            groups,
            native_allowed,
            marked,
            prepare,
            |receipt, head| {
                self.published.push((receipt, head));
            },
        );
    }

    /// Finish outside all process and table guards. Reclaim only these
    /// publications if the caller cannot learn their numbers.
    fn report<const FIRST: i32>(
        self,
        table: &Mutex<DescriptorTable<T, FIRST>>,
        info: u64,
        mut answer: wire::RecvInfoV1,
    ) -> Result<(), isize> {
        release_objects(self.held);
        answer.objects = self.published.len() as u32;
        let result = report_receive(info, &answer, &self.published);
        if info == 0 || result.is_err() {
            let detached = {
                let mut table = table.lock();
                self.published
                    .into_iter()
                    .filter_map(|(entry, _)| table.rollback(entry, None))
                    .collect::<Vec<_>>()
            };
            T::wake(detached.iter().flat_map(TableEntry::released).collect());
        }
        result
    }
}

pub(crate) fn release_objects<T: TableEntry>(objects: impl IntoIterator<Item = T>) {
    let mut wake = Vec::new();
    for entry in objects {
        wake.extend(entry.released());
    }
    T::wake(wake);
}

fn report_receive(
    info: u64,
    answer: &wire::RecvInfoV1,
    publications: &[(DescriptorPublication, bool)],
) -> Result<(), isize> {
    if info == 0 {
        return Ok(());
    }
    let mut bytes = [0u8; wire::RECV_INFO_BYTES_V1 + 4 * wire::MAX_OBJECTS_V1 as usize];
    // SAFETY: RecvInfoV1 contains initialized repr(C) integer fields only.
    let head = unsafe {
        core::slice::from_raw_parts(
            (answer as *const wire::RecvInfoV1).cast::<u8>(),
            wire::RECV_INFO_BYTES_V1,
        )
    };
    bytes[..wire::RECV_INFO_BYTES_V1].copy_from_slice(head);
    for (i, (published, head)) in publications.iter().enumerate() {
        let at = wire::RECV_INFO_BYTES_V1 + 4 * i;
        let number = published.number | if *head { wire::OBJECT_TRIPLE_V1 } else { 0 };
        bytes[at..at + 4].copy_from_slice(&number.to_le_bytes());
    }
    let used = wire::RECV_INFO_BYTES_V1 + 4 * publications.len();
    io_copy::write_current(NR, info, &bytes[..used])
}

pub(crate) fn query<T: Clone, S: Clone>(
    channel: &Channel<T, S>,
    end: End,
    flags: u32,
    out: u64,
    seen_by: impl FnOnce(&S) -> [u32; 3],
) -> Result<(), isize> {
    let facts = channel.facts(end);
    let [peer_pid, peer_uid, peer_gid] = channel.creator(end.peer()).map_or([0; 3], seen_by);
    let info = wire::QueryV1 {
        queued: facts.queued as u64,
        room: facts.room as u64,
        rights: u64::from(facts.rights),
        peer: u64::from(facts.peer_sends) * wire::PEER_SENDS_V1
            | u64::from(facts.peer_receives) * wire::PEER_RECEIVES_V1
            | u64::from(facts.peer_held) * wire::PEER_HELD_V1,
        flags: u64::from(flags),
        next: facts.next as u64,
        peer_pid,
        peer_uid,
        peer_gid,
        next_flags: if facts.next_record {
            wire::RECV_RECORD_V1
        } else {
            0
        },
    };
    // SAFETY: the record contains initialized repr(C) integers only.
    let bytes = unsafe {
        core::slice::from_raw_parts((&raw const info).cast::<u8>(), wire::QUERY_BYTES_V1)
    };
    io_copy::write_current(NR, out, bytes)
}
