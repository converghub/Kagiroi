//! Owner and reader custody for a protected, time-limited byte buffer.
extern crate alloc;

use super::secret_bytes::zeroize;
use crate::sync::Mutex;
use abi::linux_compat_ephemeral::{
    LinuxCompatEphemeralPrivateFileOperationOutcomeV1 as LeaseOutcome,
    LinuxCompatEphemeralPrivateFileOwnedConsumerPermitV1 as ConsumerPermit,
    LinuxCompatEphemeralPrivateFileOwnerAuthorityV1 as OwnerAuthority,
    linux_compat_ephemeral_private_file_consumer_permit_commitment_v1 as consumer_permit_commitment,
};
use alloc::collections::BTreeMap;
use alloc::vec::Vec;
use core::borrow::Borrow;
#[cfg(target_arch = "aarch64")]
use core::cmp::min;

#[derive(Clone)]
pub(crate) struct BoundReader {
    pub(crate) binder_pid: u32,
    pub(crate) consumer_pid: u32,
    pub(crate) consumer_tgid: u32,
    pub(crate) epoch: u64,
    pub(crate) binding_context: [u8; 32],
    pub(crate) permit_commitment: [u8; 32],
}

impl BoundReader {
    pub(crate) fn from_permit(
        binder_pid: u32,
        consumer_pid: u32,
        consumer_tgid: u32,
        permit: &ConsumerPermit,
    ) -> Result<Self, isize> {
        Ok(Self {
            binder_pid,
            consumer_pid,
            consumer_tgid,
            epoch: permit.epoch(),
            binding_context: *permit.binding_context(),
            permit_commitment: consumer_permit_commitment(permit)
                .map_err(|_| abi::errno::EINVAL)?,
        })
    }

    pub(crate) fn same_binding(&self, candidate: &Self) -> bool {
        self.binder_pid == candidate.binder_pid
            && self.consumer_pid == candidate.consumer_pid
            && self.consumer_tgid == candidate.consumer_tgid
            && self.epoch == candidate.epoch
            && self.binding_context == candidate.binding_context
            && commitments_equal(&self.permit_commitment, &candidate.permit_commitment)
    }

    pub(crate) fn volatile_zeroize(&mut self) {
        zeroize(&mut self.binding_context);
        zeroize(&mut self.permit_commitment);
        self.binder_pid = 0;
        self.consumer_pid = 0;
        self.consumer_tgid = 0;
        self.epoch = 0;
    }
}

impl Drop for BoundReader {
    fn drop(&mut self) {
        self.volatile_zeroize();
    }
}

pub(crate) struct ProtectedInput {
    pub(crate) owner_pid: u32,
    pub(crate) generation: u64,
    pub(crate) lease_deadline_tick: u64,
    pub(crate) authority: OwnerAuthority,
    pub(crate) data: Vec<u8>,
    pub(crate) consumer: Option<BoundReader>,
    last_unbound: Option<BoundReader>,
    pub(crate) expired_owner_commitment: Option<[u8; 32]>,
}

impl ProtectedInput {
    pub(crate) fn new(
        owner_pid: u32,
        generation: u64,
        lease_deadline_tick: u64,
        authority: OwnerAuthority,
        data: Vec<u8>,
    ) -> Self {
        Self {
            owner_pid,
            generation,
            lease_deadline_tick,
            authority,
            data,
            consumer: None,
            last_unbound: None,
            expired_owner_commitment: None,
        }
    }

    pub(crate) fn bind(&mut self, reader: BoundReader) {
        self.last_unbound = None;
        self.consumer = Some(reader);
    }

    pub(crate) fn zeroize_secret_material(&mut self) {
        zeroize(self.data.as_mut_slice());
        self.data.clear();
        self.consumer = None;
        self.last_unbound = None;
        self.authority.volatile_zeroize();
    }

    pub(crate) fn retire_consumer(&mut self) -> Result<(), isize> {
        let held = self.consumer.take().ok_or(abi::errno::ESTALE)?;
        let epoch = held.epoch;
        self.last_unbound = Some(held);
        self.authority
            .advance_after_unbind(epoch)
            .map_err(|_| abi::errno::ESTALE)
    }

    pub(crate) fn unbind(
        &mut self,
        matches: impl Fn(&BoundReader) -> bool,
        allows_live_release: bool,
    ) -> Result<LeaseOutcome, isize> {
        let Some(bound) = self.consumer.as_ref() else {
            return if self.last_unbound.as_ref().is_some_and(matches) {
                Ok(LeaseOutcome::AlreadyTerminal)
            } else {
                Err(abi::errno::ESTALE)
            };
        };
        if !matches(bound) || !allows_live_release {
            return Err(abi::errno::EPERM);
        }
        self.retire_consumer()?;
        Ok(LeaseOutcome::Applied)
    }

    pub(crate) fn expire_if_due(&mut self, now_tick: u64) -> bool {
        if self.expired_owner_commitment.is_none()
            && (now_tick == 0 || now_tick < self.lease_deadline_tick)
        {
            return false;
        }
        if self.expired_owner_commitment.is_none() {
            self.expired_owner_commitment = Some(self.authority.tombstone_commitment());
            self.zeroize_secret_material();
        }
        true
    }

    pub(crate) fn matches_live_reader(
        &mut self,
        owner_pid: u32,
        generation: u64,
        reader: &BoundReader,
        now_tick: u64,
    ) -> bool {
        !self.expire_if_due(now_tick)
            && self.owner_pid == owner_pid
            && self.generation == generation
            && self
                .consumer
                .as_ref()
                .is_some_and(|current| reader.same_binding(current))
    }

    pub(crate) fn expired_owner_matches(&self, owner_pid: u32, authority: &OwnerAuthority) -> bool {
        let Some(commitment) = self.expired_owner_commitment else {
            return false;
        };
        if self.owner_pid != owner_pid || self.generation != authority.generation() {
            return false;
        }
        let mut candidate = authority.tombstone_commitment();
        let mut difference = 0u8;
        for (left, right) in candidate.iter().zip(commitment.iter()) {
            difference |= *left ^ *right;
        }
        zeroize(&mut candidate);
        difference == 0
    }
}

impl Drop for ProtectedInput {
    fn drop(&mut self) {
        self.zeroize_secret_material();
        if let Some(mut commitment) = self.expired_owner_commitment.take() {
            zeroize(&mut commitment);
        }
        self.generation = 0;
        self.lease_deadline_tick = 0;
    }
}

/// Bind a bearer-authorized generation to one exact initial process while its
/// Kernel creation transaction is still closed. The kernel interprets no path
/// or application policy.
pub(crate) fn bind_consumer<K: Ord>(
    inputs: &Mutex<BTreeMap<K, ProtectedInput>>,
    binder_pid: u32,
    permit: &ConsumerPermit,
    consumer_pid: u32,
    consumer_tgid: u32,
) -> Result<(), isize> {
    if !abi::proc::exact_pid_identity_is_valid_v1(binder_pid)
        || !permit.is_valid()
        || !abi::proc::exact_pid_identity_is_valid_v1(consumer_pid)
        || consumer_pid != consumer_tgid
    {
        return Err(abi::errno::EINVAL);
    }
    // Keep the creation-phase guard through permit verification and custody
    // installation. Commit cannot transition the target runnable in between.
    let proc_table = crate::proc::PROC_TABLE.lock();
    let target_is_closed = proc_table.get_opt(consumer_pid).is_some_and(|entry| {
        entry.creation_phase == abi::proc::ENV_CREATION_PHASE_CREATING
            && entry.creation_creator_pid == binder_pid
    });
    if !target_is_closed {
        return Err(abi::errno::EPERM);
    }
    let mut custody = inputs.lock();
    let Some(file) = custody
        .values_mut()
        .find(|file| file.generation == permit.generation())
    else {
        return Err(abi::errno::ENOENT);
    };
    if file.expire_if_due(crate::sched::arch::tick_count())
        || file.owner_pid == binder_pid
        || file.consumer.is_some()
        || !file.authority.accepts_consumer_permit(permit)
    {
        return Err(abi::errno::EPERM);
    }
    file.bind(BoundReader::from_permit(
        binder_pid,
        consumer_pid,
        consumer_tgid,
        permit,
    )?);
    drop(custody);
    drop(proc_table);
    Ok(())
}

/// The exact binder may roll back a pre-runnable spawn attempt. The publisher
/// may release a completed consumer so the same opaque generation can be
/// rebound to the next exact process in a bounded collaboration.
pub(crate) fn unbind_consumer_permit<K: Ord>(
    inputs: &Mutex<BTreeMap<K, ProtectedInput>>,
    caller_pid: u32,
    permit: &ConsumerPermit,
    consumer_pid: u32,
    consumer_tgid: u32,
) -> Result<LeaseOutcome, isize> {
    if !abi::proc::exact_pid_identity_is_valid_v1(caller_pid)
        || !permit.is_valid()
        || consumer_pid != consumer_tgid
    {
        return Err(abi::errno::EINVAL);
    }
    let mut custody = inputs.lock();
    let Some(file) = custody
        .values_mut()
        .find(|file| file.generation == permit.generation())
    else {
        return Err(abi::errno::ENOENT);
    };
    if file.expire_if_due(crate::sched::arch::tick_count()) {
        return Err(abi::errno::ESTALE);
    }
    let candidate = BoundReader::from_permit(caller_pid, consumer_pid, consumer_tgid, permit)?;
    let authorized = file.authority.accepts_consumer_permit(permit);
    file.unbind(|held| held.same_binding(&candidate), authorized)
}

pub(crate) fn unbind_consumer_owner<K: Ord>(
    inputs: &Mutex<BTreeMap<K, ProtectedInput>>,
    caller_pid: u32,
    authority: &OwnerAuthority,
    consumer_pid: u32,
    consumer_tgid: u32,
    epoch: u64,
    binding_context: [u8; 32],
) -> Result<LeaseOutcome, isize> {
    if !abi::proc::exact_pid_identity_is_valid_v1(caller_pid)
        || !authority.is_valid()
        || consumer_pid != consumer_tgid
        || epoch == 0
        || binding_context == [0; 32]
    {
        return Err(abi::errno::EINVAL);
    }
    let mut custody = inputs.lock();
    let Some(file) = custody
        .values_mut()
        .find(|file| file.authority.same_owner_authority(authority))
    else {
        return Err(abi::errno::ENOENT);
    };
    if file.owner_pid != caller_pid {
        return Err(abi::errno::EPERM);
    }
    if file.expire_if_due(crate::sched::arch::tick_count()) {
        return Err(abi::errno::ESTALE);
    }
    let matches_identity = |bound: &BoundReader| {
        bound.consumer_pid == consumer_pid
            && bound.consumer_tgid == consumer_tgid
            && bound.epoch == epoch
            && bound.binding_context == binding_context
    };
    file.unbind(matches_identity, true)
}

pub(crate) fn reader_matches(
    caller_pid: u32,
    owner_pid: u32,
    generation: u64,
    bound: &BoundReader,
    expected_generation: u64,
    expected_tgid: u32,
    group_of: impl FnOnce(u32) -> u32,
) -> bool {
    abi::proc::exact_pid_identity_is_valid_v1(caller_pid)
        && abi::proc::exact_pid_identity_is_valid_v1(owner_pid)
        && caller_pid != owner_pid
        && generation == expected_generation
        && abi::proc::exact_pid_identity_is_valid_v1(bound.consumer_pid)
        && abi::proc::exact_pid_identity_is_valid_v1(bound.consumer_tgid)
        && bound.consumer_tgid == expected_tgid
        && bound.consumer_pid == bound.consumer_tgid
        && group_of(caller_pid) == expected_tgid
        && {
            let proc_table = crate::proc::PROC_TABLE.lock();
            proc_table.get_opt(caller_pid).is_some() && proc_table.get_opt(owner_pid).is_some()
        }
}

#[cfg(target_arch = "aarch64")]
pub(crate) struct ReadRequest {
    pub(crate) caller_pid: u32,
    pub(crate) generation: u64,
    pub(crate) consumer_tgid: u32,
    pub(crate) start: usize,
    pub(crate) buf: u64,
    pub(crate) count: usize,
}

/// Bounded copy of a reader-authorized secret. The caller projects a name
/// or handle to the opaque key and validates that projection at commit.
#[cfg(target_arch = "aarch64")]
pub(crate) fn read<K, Q, Write>(
    inputs: &Mutex<BTreeMap<K, ProtectedInput>>,
    key: &Q,
    reader: ReadRequest,
    group_of: impl FnOnce(u32) -> u32,
    prepare: impl Fn(u64, usize) -> Result<Write, ()>,
    validate_projection: impl Fn() -> Result<(), isize>,
) -> Result<usize, isize>
where
    K: Borrow<Q> + Ord,
    Q: Ord + ?Sized,
    Write: FnOnce(&[u8]) -> Result<(), ()>,
{
    let ReadRequest {
        caller_pid,
        generation,
        consumer_tgid,
        start,
        buf,
        count,
    } = reader;
    if count == 0 {
        return Ok(0);
    }
    // Capture only a zeroizing commitment snapshot. Raw permit tags never
    // leave persistent kernel custody.
    let (owner_pid, bound) = {
        let mut custody = inputs.lock();
        let Some(file) = custody.get_mut(key) else {
            return Err(abi::errno::ESTALE);
        };
        if file.expire_if_due(crate::sched::arch::tick_count()) {
            return Err(abi::errno::ESTALE);
        }
        let Some(bound) = file.consumer.as_ref() else {
            return Err(abi::errno::EPERM);
        };
        (file.owner_pid, bound.clone())
    };
    if !reader_matches(
        caller_pid,
        owner_pid,
        generation,
        &bound,
        generation,
        consumer_tgid,
        group_of,
    ) {
        return Err(abi::errno::EPERM);
    }
    let mut copied = 0usize;
    while copied < count {
        let destination = buf
            .checked_add(u64::try_from(copied).map_err(|_| abi::errno::EFAULT)?)
            .ok_or(abi::errno::EFAULT)?;
        let source_start = start.checked_add(copied).ok_or(abi::errno::EINVAL)?;
        let planned = {
            let mut custody = inputs.lock();
            let Some(file) = custody.get_mut(key) else {
                return if copied == 0 {
                    Err(abi::errno::ESTALE)
                } else {
                    Ok(copied)
                };
            };
            if !file.matches_live_reader(
                owner_pid,
                generation,
                &bound,
                crate::sched::arch::tick_count(),
            ) {
                return if copied == 0 {
                    Err(abi::errno::ESTALE)
                } else {
                    Ok(copied)
                };
            }
            let available = file.data.len().saturating_sub(source_start);
            min(
                min(available, count - copied),
                0x1000usize - (destination as usize & 0xfff),
            )
        };
        if planned == 0 {
            return Ok(copied);
        }

        // Fault resolution and exact mapping custody are completed before any
        // secret slice is borrowed or expiry custody is acquired.
        // No lock is held here: the preparation waits for a writer of the
        // reader's address space instead of a refusal for a moment (12-10).
        let prepared = match prepare(destination, planned) {
            Ok(prepared) => prepared,
            Err(_) if copied != 0 => return Ok(copied),
            Err(_) => return Err(abi::errno::EFAULT),
        };
        // The potentially blocking custody acquisition happens with IRQs in
        // their prior state. Once owned, mask DAIF reversibly so neither an IRQ
        // return nor a scheduler handoff can split final validation from the
        // bounded no-fault commit.
        let mut custody = inputs.lock();
        let daif_guard = match crate::arch::aarch64::cpu::reversible_daif_mask() {
            Ok(guard) => guard,
            Err(_) => {
                drop(custody);
                return if copied == 0 {
                    Err(abi::errno::EIO)
                } else {
                    Ok(copied)
                };
            }
        };
        // No early return may bypass the explicit custody-before-DAIF release
        // below. All failure paths are values owned by this bounded closure.
        let commit_result = (|| -> Result<(), isize> {
            let file = custody.get_mut(key).ok_or(abi::errno::ESTALE)?;
            if !file.matches_live_reader(
                owner_pid,
                generation,
                &bound,
                crate::sched::arch::tick_count(),
            ) || file.data.len().saturating_sub(source_start) < planned
            {
                return Err(abi::errno::ESTALE);
            }
            validate_projection()?;
            prepared(&file.data[source_start..source_start + planned])
                .map_err(|_| abi::errno::EFAULT)
        })();
        // Expiry linearization owns the same custody. Releasing it only after
        // the commit means expiry is globally ordered wholly before (denied)
        // or wholly after (already committed), never through a chunk. Restore
        // DAIF only after secret custody is no longer held.
        drop(custody);
        let restore_result = daif_guard.rollback();
        let commit_result = if restore_result.is_err() {
            // A committed byte cannot be recalled, but a failed DAIF restore
            // must never be reported as successful collaboration progress.
            Err(abi::errno::EIO)
        } else {
            commit_result
        };
        if let Err(error) = commit_result {
            return if copied == 0 { Err(error) } else { Ok(copied) };
        }
        copied = copied.checked_add(planned).ok_or(abi::errno::EFAULT)?;
    }
    Ok(copied)
}

/// A bounded ledger for idempotent receipt lookup after the payload is gone.
pub(crate) struct TerminalInputs {
    records: BTreeMap<u64, TerminalInput>,
    capacity: usize,
}

#[derive(Clone, Copy)]
pub(crate) struct TerminalInput {
    pub(crate) owner_pid: u32,
    pub(crate) owner_commitment: [u8; 32],
    pub(crate) outcome: LeaseOutcome,
}

impl TerminalInputs {
    pub(crate) const fn new(capacity: usize) -> Self {
        Self {
            records: BTreeMap::new(),
            capacity,
        }
    }

    pub(crate) fn record(&mut self, generation: u64, terminal: TerminalInput) {
        self.records.insert(generation, terminal);
        while self.records.len() > self.capacity {
            self.records.pop_first();
        }
    }

    pub(crate) fn outcome(
        &self,
        owner_pid: u32,
        authority: &OwnerAuthority,
    ) -> Result<LeaseOutcome, isize> {
        let terminal = self
            .records
            .get(&authority.generation())
            .ok_or(abi::errno::ENOENT)?;
        let mut candidate = authority.tombstone_commitment();
        let matches = commitments_equal(&candidate, &terminal.owner_commitment);
        zeroize(&mut candidate);
        if terminal.owner_pid != owner_pid || !matches {
            return Err(abi::errno::EPERM);
        }
        Ok(terminal.outcome)
    }
}

fn commitments_equal(left: &[u8; 32], right: &[u8; 32]) -> bool {
    let mut difference = 0;
    for (left, right) in left.iter().zip(right) {
        difference |= *left ^ *right;
    }
    difference == 0
}

/// The interrupt path enforces only the absolute deadline already in custody.
pub(crate) fn expire_ready<K>(
    inputs: &Mutex<BTreeMap<K, ProtectedInput>>,
    now: u64,
    capacity: usize,
) {
    if now == 0 {
        return;
    }
    if let Some(mut live) = inputs.try_lock() {
        for input in live.values_mut().take(capacity) {
            input.expire_if_due(now);
        }
    }
}

/// Resolve one exact live reader, then recheck its publication before using it.
pub(crate) fn open<K: Ord + Borrow<Q>, Q: Ord + ?Sized>(
    inputs: &Mutex<BTreeMap<K, ProtectedInput>>,
    name: &Q,
    caller: u32,
    tick: impl Fn() -> u64,
    group: impl FnOnce(u32) -> u32,
    generation_live: impl FnOnce(u64) -> bool,
) -> Result<(u64, u32, usize), isize> {
    let (owner_pid, generation, reader) = {
        let mut custody = inputs.lock();
        let input = custody.get_mut(name).ok_or(abi::errno::ENOENT)?;
        if input.expire_if_due(tick()) {
            return Err(abi::errno::ESTALE);
        }
        let reader = input.consumer.as_ref().ok_or(abi::errno::EPERM)?;
        (input.owner_pid, input.generation, reader.clone())
    };
    if !reader_matches(
        caller,
        owner_pid,
        generation,
        &reader,
        generation,
        reader.consumer_tgid,
        group,
    ) {
        return Err(abi::errno::EPERM);
    }
    let mut custody = inputs.lock();
    let input = custody.get_mut(name).ok_or(abi::errno::ESTALE)?;
    if !input.matches_live_reader(owner_pid, generation, &reader, tick())
        || !generation_live(generation)
    {
        return Err(abi::errno::ESTALE);
    }
    Ok((generation, reader.consumer_tgid, input.data.len()))
}

/// End a protected input while the exact namespace owner participates in the
/// same transaction. Lock order is input, namespace, terminal receipt.
pub(crate) fn revoke<K: Ord + Clone, N>(
    inputs: &Mutex<BTreeMap<K, ProtectedInput>>,
    terminal: &Mutex<TerminalInputs>,
    owner_pid: u32,
    authority: &OwnerAuthority,
    now: u64,
    namespace: impl FnOnce() -> N,
    release_name: impl FnOnce(&mut N, &K, u64) -> Result<(), isize>,
) -> Result<LeaseOutcome, isize> {
    if !abi::proc::exact_pid_identity_is_valid_v1(owner_pid) || !authority.is_valid() {
        return Err(abi::errno::EINVAL);
    }
    let mut custody = inputs.lock();
    let Some(key) = custody.iter_mut().find_map(|(key, input)| {
        if input.generation != authority.generation() {
            return None;
        }
        input.expire_if_due(now);
        (input.authority.same_owner_authority(authority)
            || input.expired_owner_matches(owner_pid, authority))
        .then(|| key.clone())
    }) else {
        return terminal.lock().outcome(owner_pid, authority);
    };
    let input = custody.get_mut(&key).ok_or(abi::errno::ESTALE)?;
    if input.owner_pid != owner_pid {
        return Err(abi::errno::EPERM);
    }
    let expired = input.expired_owner_matches(owner_pid, authority);
    let owner_commitment = if expired {
        input
            .expired_owner_commitment
            .take()
            .ok_or(abi::errno::ESTALE)?
    } else {
        input.authority.tombstone_commitment()
    };
    let mut names = namespace();
    let outcome = match release_name(&mut names, &key, input.generation) {
        Ok(()) if expired => LeaseOutcome::AlreadyTerminal,
        Ok(()) => LeaseOutcome::Applied,
        Err(_) => LeaseOutcome::TerminalNamespacePoisoned,
    };
    input.zeroize_secret_material();
    terminal.lock().record(
        authority.generation(),
        TerminalInput {
            owner_pid,
            owner_commitment,
            outcome: if outcome == LeaseOutcome::Applied {
                LeaseOutcome::AlreadyTerminal
            } else {
                outcome
            },
        },
    );
    custody.remove(&key);
    Ok(outcome)
}

/// Reclaim the departing owner's inputs and end the last member's read grant.
pub(crate) fn retire_actor<K: Ord + Clone, N>(
    inputs: &Mutex<BTreeMap<K, ProtectedInput>>,
    terminal: &Mutex<TerminalInputs>,
    exited_pid: u32,
    exited_group: u32,
    last_member: bool,
    namespace: impl FnOnce() -> N,
    mut release_name: impl FnMut(&mut N, &K, u64) -> Result<(), isize>,
) {
    if exited_pid == 0 {
        return;
    }
    let mut custody = inputs.lock();
    let mut retired = custody
        .iter()
        .filter(|(_, input)| {
            input.owner_pid == exited_pid || (last_member && input.owner_pid == exited_group)
        })
        .map(|(key, _)| key.clone())
        .collect::<Vec<_>>();
    if last_member {
        for (key, input) in custody.iter_mut() {
            if input
                .consumer
                .as_ref()
                .is_some_and(|reader| reader.consumer_tgid == exited_group)
                && input.retire_consumer().is_err()
                && !retired.contains(key)
            {
                retired.push(key.clone());
            }
        }
    }
    if retired.is_empty() {
        return;
    }
    let mut names = namespace();
    let mut receipts = terminal.lock();
    for key in retired {
        let Some(input) = custody.get_mut(&key) else {
            continue;
        };
        let generation = input.generation;
        let owner_commitment = input
            .expired_owner_commitment
            .take()
            .unwrap_or_else(|| input.authority.tombstone_commitment());
        let outcome = if release_name(&mut names, &key, generation).is_ok() {
            LeaseOutcome::AlreadyTerminal
        } else {
            LeaseOutcome::TerminalNamespacePoisoned
        };
        input.zeroize_secret_material();
        receipts.record(
            generation,
            TerminalInput {
                owner_pid: input.owner_pid,
                owner_commitment,
                outcome,
            },
        );
        custody.remove(&key);
    }
}
