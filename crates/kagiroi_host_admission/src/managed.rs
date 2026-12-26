//! Broker-owned admission and internal parent/child allocations.
//!
//! All roots use the existing ledger, lock and ticket sequence. Child grants
//! subdivide a root; they never add bytes to the host. An ID read from an
//! environment variable is only a lookup key: the trusted caller must verify
//! current owner, source, process birth and the parent relation through `Host`.
//! No Drop, PID disappearance or timeout releases a started grant.
use super::*;
use std::collections::BTreeSet;

pub const MANAGED_SCHEMA: &str = "kagiroi.host_ram.managed.v1";
const MAX_CHILDREN: usize = 128;

/// Only closed, small contracts can consume the feedback reserve. The trusted
/// planner must independently recognize the exact workload through `Host`.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(rename_all = "snake_case")]
pub enum FeedbackKind {
    SourceJsonContract,
    GatePlanContract,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct FeedbackPolicy {
    pub reserved_bytes: u64,
    pub max_root_bytes: u64,
    pub max_roots: u32,
    pub max_execution_ms: u64,
    pub allowed: Vec<FeedbackKind>,
}

impl FeedbackPolicy {
    pub const fn disabled() -> Self {
        Self {
            reserved_bytes: 0,
            max_root_bytes: 0,
            max_roots: 0,
            max_execution_ms: 0,
            allowed: Vec::new(),
        }
    }

    /// The feedback reserve an isolated evaluation config uses unless it
    /// names another: 1 GiB in one root for at most 30 s (Issue #195 lead
    /// decision 2026-11-14, from B/mixed-01). The shared default stays
    /// `disabled`; enabling it there is a separate decision. With the default
    /// `max_root_grants` of 4, heavy work keeps 3 roots.
    pub fn isolated_default() -> Self {
        Self {
            reserved_bytes: 1 << 30,
            max_root_bytes: 1 << 30,
            max_roots: 1,
            max_execution_ms: 30_000,
            allowed: vec![FeedbackKind::SourceJsonContract],
        }
    }

    pub(super) fn valid(&self) -> bool {
        if self.reserved_bytes == 0 {
            return *self == Self::disabled();
        }
        self.reserved_bytes <= MAX_STAGE_BYTES
            && self.max_root_bytes > 0
            && self.max_root_bytes <= self.reserved_bytes
            && (1..=4).contains(&self.max_roots)
            && (1..=180_000).contains(&self.max_execution_ms)
            && !self.allowed.is_empty()
            && self.allowed.iter().collect::<BTreeSet<_>>().len() == self.allowed.len()
    }
}

impl Default for FeedbackPolicy {
    fn default() -> Self {
        Self::disabled()
    }
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Phase {
    ProducerBuild,
    DevelopmentCycle,
    HostGate,
    CargoGate,
    Worker,
    BrokerBootstrap,
    LiveTarget,
    Feedback,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "kebab-case")]
pub enum ExecutionClass {
    AuthorityFreeLocalDiagnostic,
    DescendantContained,
    QemuGuestContained,
    ContainerizationGuestContained,
}

/// An owner is an exact broker flight or trusted bootstrap operation, not a
/// pathname or PID alone. These fields identify resource ownership only;
/// they grant neither execution authority nor acceptance/release authority.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Owner {
    pub checkout: String,
    pub checkout_identity: (u64, u64),
    pub action_digest: String,
    pub source_generation: String,
    pub epoch: u64,
    pub nonce: String,
    pub pid: u32,
    pub process_birth: String,
    pub boot_session: String,
    pub scope: String,
    pub phase: Phase,
    pub execution_class: ExecutionClass,
}

fn text_valid(value: &str, max: usize) -> bool {
    !value.is_empty() && value.len() <= max && !value.chars().any(char::is_control)
}

fn digest_valid(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

impl Owner {
    pub fn validate(&self) -> Result<(), AdmissionError> {
        if !Path::new(&self.checkout).is_absolute()
            || !text_valid(&self.checkout, 4096)
            || !digest_valid(&self.action_digest)
            || !digest_valid(&self.source_generation)
            || self.epoch == 0
            || !text_valid(&self.nonce, 128)
            || self.pid == 0
            || !text_valid(&self.process_birth, 256)
            || !text_valid(&self.boot_session, 128)
            || !text_valid(&self.scope, 256)
        {
            return Err(rejected("host_ram_owner_invalid"));
        }
        Ok(())
    }

    fn current_path(&self) -> Result<(), AdmissionError> {
        self.validate()?;
        let path = Path::new(&self.checkout);
        if path_text(&fs::canonicalize(path)?)? != self.checkout
            || dir_identity(path)? != self.checkout_identity
        {
            return Err(rejected("host_ram_checkout_identity_changed"));
        }
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case", tag = "kind", content = "contract")]
pub enum Work {
    Heavy,
    Feedback(FeedbackKind),
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case", tag = "state", content = "reason")]
pub enum State {
    Reserved,
    Started,
    Held(String),
}

impl State {
    fn usable(&self) -> bool {
        matches!(self, Self::Reserved | Self::Started)
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct RootGrant {
    pub grant_id: String,
    pub owner: Owner,
    pub bytes: u64,
    /// The controller's own portion, in addition to direct child allocations.
    pub resident_bytes: u64,
    pub work: Work,
    pub ticket: u64,
    pub state: State,
    pub admitted_unix_ms: u64,
    /// A supervisor bound, not a TTL that releases the reservation.
    pub max_execution_ms: Option<u64>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct RootWaiter {
    pub ticket: u64,
    pub owner: Owner,
    pub bytes: u64,
    pub resident_bytes: u64,
    pub work: Work,
    pub enqueued_unix_ms: u64,
    pub hold: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct ChildGrant {
    pub grant_id: String,
    pub root_id: String,
    pub parent_id: String,
    pub owner: Owner,
    pub bytes: u64,
    pub resident_bytes: u64,
    pub state: State,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct History {
    pub owner: Owner,
    pub grant_id: Option<String>,
    pub ticket: Option<u64>,
    pub reason: String,
    pub at_unix_ms: u64,
    pub terminal: Option<Terminal>,
}

/// Original immutable supervision/recovery evidence. A trusted verifier must
/// check its digest, owner binding, outcome and cleanup before `Ended` releases.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Terminal {
    pub reference: String,
    pub bytes_digest: String,
    pub observation_scope: String,
}

pub enum Completion {
    NotStarted,
    Ended(Terminal),
    Unknown(String),
}

/// All callbacks are bounded, nonwaiting reads. Callers must not carry a
/// scheduler/store lock across `acquire_root`. No environment-supplied ID can
/// implement these verifications. Recovery may verify a terminal for a dead
/// original owner without pretending that owner is current.
pub trait Host: super::Host {
    /// Classify only a verified maintenance command. Scope names are not authority.
    fn storage_relief(&self, _owner: &Owner) -> bool {
        false
    }
    /// Isolated ledgers never depend on the test machine's physical free space.
    fn storage_available(&self, dir: &Path, owner: &Owner) -> Result<Option<u64>, AdmissionError> {
        if !shared_ledger(dir, super::default_dir()) {
            return Ok(None);
        }
        let path = std::ffi::CString::new(owner.checkout.as_bytes())
            .map_err(|_| rejected("host_storage_path_invalid"))?;
        let mut stat = std::mem::MaybeUninit::<libc::statvfs>::uninit();
        // SAFETY: path is NUL terminated and stat is read only on success.
        if unsafe { libc::statvfs(path.as_ptr(), stat.as_mut_ptr()) } != 0 {
            return Err(std::io::Error::last_os_error().into());
        }
        // SAFETY: statvfs initialized the entire result above.
        let stat = unsafe { stat.assume_init() };
        if stat.f_frsize == 0
            || dir_identity(Path::new(&owner.checkout))? != owner.checkout_identity
        {
            return Err(rejected("host_storage_observation_invalid"));
        }
        u64::from(stat.f_bavail)
            .checked_mul(u64::from(stat.f_frsize))
            .map(Some)
            .ok_or_else(|| rejected("host_storage_observation_overflow"))
    }
    fn verify_owner(&self, owner: &Owner) -> Result<(), AdmissionError>;
    fn verify_parent(&self, parent: &Owner, child: &Owner) -> Result<(), AdmissionError>;
    fn verify_feedback(&self, owner: &Owner, kind: FeedbackKind) -> Result<(), AdmissionError>;
    fn verify_terminal(&self, owner: &Owner, terminal: &Terminal) -> Result<(), AdmissionError>;
}

#[derive(Clone, Debug)]
pub struct RootRequest {
    pub owner: Owner,
    pub bytes: u64,
    pub resident_bytes: u64,
    pub work: Work,
}

/// A reference is not authority. Reopening and borrowing always compare it
/// with the current ledger and ask the trusted owner/parent verifier.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Reference {
    pub grant_id: String,
    pub root_id: String,
    pub owner: Owner,
}

#[derive(Clone, Debug)]
pub struct Lease {
    dir: PathBuf,
    reference: Reference,
    pub bytes: u64,
    pub max_execution_ms: Option<u64>,
    // Only the process that acquired this live handle may cancel Reserved.
    // A reference reopened for recovery is never cancellation authority.
    cancellation_owner_pid: Option<u32>,
}

impl Lease {
    pub fn reference(&self) -> &Reference {
        &self.reference
    }
}

pub enum Attempt {
    Admitted(Lease),
    Waiting {
        ticket: u64,
        position: usize,
        revision: u64,
    },
    Refused,
}

fn record(reason: &str, owner: &Owner) -> Value {
    json!({
        "schema": MANAGED_SCHEMA, "arbiter": ARBITER, "owner": owner,
        "reason": reason, "admitted": false, "acceptance_eligible": false,
        "release_proof": false, "resource_accounting_only": true,
    })
}

fn valid_request(request: &RootRequest, policy: &Policy) -> bool {
    request.owner.validate().is_ok()
        && (1..=MAX_STAGE_BYTES).contains(&request.bytes)
        && request.resident_bytes <= request.bytes
        && match request.work {
            Work::Heavy => request.owner.phase != Phase::Feedback,
            Work::Feedback(kind) => {
                request.owner.phase == Phase::Feedback
                    && policy.feedback.reserved_bytes > 0
                    && request.bytes <= policy.feedback.max_root_bytes
                    && policy.feedback.allowed.contains(&kind)
            }
        }
}

pub(super) fn feedback_held(ledger: &Ledger) -> u64 {
    ledger
        .managed_roots
        .iter()
        .filter(|root| matches!(root.work, Work::Feedback(_)))
        .fold(0u64, |sum, root| sum.saturating_add(root.bytes))
}

/// Managed heavy requests join the same monotonically numbered FIFO as Task
/// requests. Unknown waiters remain at their position until explicitly settled.
pub(super) fn heavy_ahead(ledger: &Ledger, ticket: Option<u64>) -> (Vec<u64>, u64) {
    let ahead: Vec<_> = ledger
        .managed_waiters
        .iter()
        .filter(|waiter| waiter.work == Work::Heavy && ticket.is_none_or(|n| waiter.ticket < n))
        .collect();
    (
        ahead.iter().map(|waiter| waiter.ticket).collect(),
        ahead
            .iter()
            .fold(0u64, |sum, waiter| sum.saturating_add(waiter.bytes)),
    )
}

fn same_lineage(parent: &Owner, child: &Owner) -> bool {
    parent.checkout == child.checkout
        && parent.checkout_identity == child.checkout_identity
        && parent.source_generation == child.source_generation
        && parent.boot_session == child.boot_session
        && parent.execution_class == child.execution_class
}

pub(super) fn validate_ledger<'a>(
    ledger: &'a Ledger,
    ids: &mut BTreeSet<&'a str>,
    tickets: &mut BTreeSet<u64>,
) -> bool {
    if ledger.child_grants.len() > MAX_CHILDREN
        || ledger.managed_history.len() > MAX_RELEASED
        || !ledger
            .managed_waiters
            .windows(2)
            .all(|pair| pair[0].ticket < pair[1].ticket)
    {
        return false;
    }
    let issued = |n| (1..ledger.next_ticket).contains(&n);
    let mut owners = Vec::new();
    for root in &ledger.managed_roots {
        if !text_valid(&root.grant_id, 256)
            || !ids.insert(&root.grant_id)
            || !issued(root.ticket)
            || !tickets.insert(root.ticket)
            || !valid_request(
                &RootRequest {
                    owner: root.owner.clone(),
                    bytes: root.bytes,
                    resident_bytes: root.resident_bytes,
                    work: root.work,
                },
                &ledger.policy,
            )
            || owners.contains(&&root.owner)
            || root.max_execution_ms
                != match root.work {
                    Work::Heavy => None,
                    Work::Feedback(_) => Some(ledger.policy.feedback.max_execution_ms),
                }
        {
            return false;
        }
        owners.push(&root.owner);
    }
    for waiter in &ledger.managed_waiters {
        if !issued(waiter.ticket)
            || !tickets.insert(waiter.ticket)
            || !valid_request(
                &RootRequest {
                    owner: waiter.owner.clone(),
                    bytes: waiter.bytes,
                    resident_bytes: waiter.resident_bytes,
                    work: waiter.work,
                },
                &ledger.policy,
            )
            || owners.contains(&&waiter.owner)
        {
            return false;
        }
        owners.push(&waiter.owner);
    }
    for child in &ledger.child_grants {
        let Some(root) = ledger
            .managed_roots
            .iter()
            .find(|root| root.grant_id == child.root_id)
        else {
            return false;
        };
        if !text_valid(&child.grant_id, 256)
            || !ids.insert(&child.grant_id)
            || child.owner.validate().is_err()
            || child.bytes == 0
            || child.resident_bytes > child.bytes
            || !same_lineage(&root.owner, &child.owner)
            || (matches!(root.work, Work::Feedback(_)) && child.owner.phase != Phase::Feedback)
        {
            return false;
        }
        let mut cursor = child.parent_id.as_str();
        let mut depth = 0;
        while cursor != root.grant_id {
            depth += 1;
            if depth > MAX_CHILDREN || cursor == child.grant_id {
                return false;
            }
            let Some(parent) = ledger.child_grants.iter().find(|candidate| {
                candidate.grant_id == cursor && candidate.root_id == root.grant_id
            }) else {
                return false;
            };
            cursor = &parent.parent_id;
        }
    }
    ledger
        .managed_roots
        .iter()
        .map(|root| (&root.grant_id, root.bytes, root.resident_bytes))
        .chain(
            ledger
                .child_grants
                .iter()
                .map(|child| (&child.grant_id, child.bytes, child.resident_bytes)),
        )
        .all(|(id, bytes, resident)| {
            let held = ledger
                .child_grants
                .iter()
                .filter(|child| child.parent_id == *id)
                .try_fold(resident, |sum, child| sum.checked_add(child.bytes));
            held.is_some_and(|held| held <= bytes)
        })
}

fn waiter_remove(ledger: &mut Ledger, index: usize, reason: &str) {
    let waiter = ledger.managed_waiters.remove(index);
    ledger.managed_history.push(History {
        owner: waiter.owner,
        grant_id: None,
        ticket: Some(waiter.ticket),
        reason: reason.into(),
        at_unix_ms: now_unix_ms(),
        terminal: None,
    });
}

// Managed reservations are local RAM accounting. A canonical operating-system
// boot UUID is a lifetime boundary for every process in that boot. Keep
// unrecognised identifiers and moved checkouts for explicit reconciliation.
fn boot_uuid(value: &str) -> bool {
    value.len() == 36
        && value.bytes().enumerate().all(|(i, b)| {
            if matches!(i, 8 | 13 | 18 | 23) {
                b == b'-'
            } else {
                b.is_ascii_hexdigit()
            }
        })
        && value.bytes().any(|b| b.is_ascii_hexdigit() && b != b'0')
}

// An old UUID in the ledger is not, by itself, evidence that this machine
// booted it. On Darwin read only framed boot records from a local root-owned
// unified-log timesync segment. Unknown formats or inaccessible history keep
// the reservation. Nothing reads log messages or accepts a caller path.
#[cfg(target_os = "macos")]
pub(super) fn local_prior_boot(root: &RootGrant) -> bool {
    // Also reject a mislabeled allocation created during this boot. Wall time
    // only narrows eligibility; the distinct OS boot UUID remains mandatory.
    let mut started = libc::timeval {
        tv_sec: 0,
        tv_usec: 0,
    };
    let mut size = std::mem::size_of_val(&started);
    // SAFETY: sysctl writes at most size bytes into the initialized timeval.
    let status = unsafe {
        libc::sysctlbyname(
            c"kern.boottime".as_ptr(),
            (&raw mut started).cast(),
            &raw mut size,
            std::ptr::null_mut(),
            0,
        )
    };
    let Some(start_ms) = u64::try_from(started.tv_sec)
        .ok()
        .and_then(|s| s.checked_mul(1000))
    else {
        return false;
    };
    if status != 0
        || size != std::mem::size_of_val(&started)
        || root.admitted_unix_ms == 0
        || root.admitted_unix_ms >= start_ms
    {
        return false;
    }
    let boot = &root.owner.boot_session;
    let dir = Path::new("/private/var/db/diagnostics/timesync");
    let trusted = |m: &fs::Metadata| m.uid() == 0 && m.mode() & 0o022 == 0;
    if !fs::symlink_metadata(dir).is_ok_and(|m| m.is_dir() && trusted(&m)) {
        return false;
    }
    let Ok(entries) = fs::read_dir(dir) else {
        return false;
    };
    entries.take(512).flatten().any(|entry| {
        let name = entry.file_name();
        let Some(stem) = name.to_str().and_then(|s| s.strip_suffix(".timesync")) else {
            return false;
        };
        if stem.len() != 16 || !stem.bytes().all(|b| b.is_ascii_hexdigit()) {
            return false;
        }
        let Ok(f) = fs::OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_CLOEXEC)
            .open(entry.path())
        else {
            return false;
        };
        if !f.metadata().is_ok_and(|m| m.is_file() && trusted(&m)) {
            return false;
        }
        timesync_segment_contains_boot(f, boot)
    })
}

// A segment can span boots. Walk complete boot (48 bytes) and clock
// (32 bytes) records from offset zero. An unknown or incomplete record
// cannot establish the alignment of any later UUID.
#[cfg(any(target_os = "macos", test))]
fn timesync_segment_contains_boot(input: impl std::io::Read, boot: &str) -> bool {
    use std::io::{BufReader, Read};
    const BOOT: [u8; 8] = [0xb0, 0xbb, 48, 0, 0, 0, 0, 0];
    const CLOCK: [u8; 8] = [0x54, 0x73, 32, 0, 0, 0, 0, 0];
    let mut reader = BufReader::new(input);
    for index in 0..8192 {
        let mut record = [0u8; 48];
        let mut tag = [0u8; 8];
        if reader.read_exact(&mut tag).is_err() {
            return false;
        }
        let size = match tag {
            BOOT => 48,
            CLOCK if index != 0 => 32,
            _ => return false,
        };
        record[..8].copy_from_slice(&tag);
        if reader.read_exact(&mut record[8..size]).is_err() {
            return false;
        }
        if tag == BOOT && timesync_boot_matches(&record, boot) {
            return true;
        }
    }
    false
}

#[cfg(any(target_os = "macos", test))]
fn timesync_boot_matches(header: &[u8; 48], boot: &str) -> bool {
    if header[..8] != [0xb0, 0xbb, 48, 0, 0, 0, 0, 0] || !boot_uuid(boot) {
        return false;
    }
    let mut digits = boot
        .bytes()
        .filter(|b| *b != b'-')
        .map(|b| (b as char).to_digit(16).unwrap() as u8);
    header[8..24].iter().all(|byte| {
        Some(*byte)
            == digits
                .next()
                .zip(digits.next())
                .map(|(hi, lo)| (hi << 4) | lo)
    })
}

#[cfg(not(target_os = "macos"))]
pub(super) fn local_prior_boot(_: &RootGrant) -> bool {
    false
}

pub(super) fn settle_previous_boot(
    ledger: &mut Ledger,
    boot: Option<&str>,
    now: u64,
    prior_boot: impl Fn(&RootGrant) -> bool,
    gone: impl Fn(u32) -> bool,
    remounted: impl Fn(&RootGrant, u64) -> bool,
) -> bool {
    let Some(current) = boot.filter(|boot| boot_uuid(boot)) else {
        return false;
    };
    // read_stored validated every parent chain and its common boot before
    // settlement. Removing the whole family is one atomic ledger write.
    let previous: BTreeSet<_> = ledger
        .managed_roots
        .iter()
        .filter(|root| {
            boot_uuid(&root.owner.boot_session)
                && !current.eq_ignore_ascii_case(&root.owner.boot_session)
                && gone(root.owner.pid)
                && ledger
                    .child_grants
                    .iter()
                    .filter(|c| c.root_id == root.grant_id)
                    .all(|c| gone(c.owner.pid))
                && prior_boot(root)
                && {
                    let path = Path::new(&root.owner.checkout);
                    let (old_dev, old_ino) = root.owner.checkout_identity;
                    root.owner.validate().is_ok()
                        && fs::canonicalize(path).is_ok_and(|p| p == path)
                        && dir_identity(path).is_ok_and(|(dev, ino)| {
                            ino == old_ino && (dev == old_dev || remounted(root, dev))
                        })
                }
        })
        .map(|root| root.grant_id.clone())
        .collect();
    end_families(ledger, &previous, "owner_lost_before_restart", now)
}

/// Why [`settle_lost_owners`] ended a root: its flight was observed gone.
pub const LOST_OWNER_REASON: &str = "owner_lost_no_process_remains";

/// Ends every root of this boot that the caller observed lost
/// ([`super::Host::managed_family_lost`]): its owner and the process of each
/// of its child grants are gone and nothing its flight started still runs.
/// A flight killed in a checkout nobody uses again has no other end before a
/// restart, and every later flight would wait behind its bytes. The whole
/// family goes in one ledger write, as after a restart, so a later recovery
/// in that checkout finds its grants already absent.
pub(super) fn settle_lost_owners(
    ledger: &mut Ledger,
    boot: Option<&str>,
    now: u64,
    lost: impl Fn(&RootGrant, &[&ChildGrant]) -> bool,
) -> bool {
    let Some(current) = boot.filter(|boot| boot_uuid(boot)) else {
        return false;
    };
    let families: BTreeSet<_> = ledger
        .managed_roots
        .iter()
        .filter(|root| {
            // Another boot's roots are `settle_previous_boot`'s: a process
            // number of that boot names nothing now.
            current.eq_ignore_ascii_case(&root.owner.boot_session) && {
                let children: Vec<_> = ledger
                    .child_grants
                    .iter()
                    .filter(|child| child.root_id == root.grant_id)
                    .collect();
                lost(root, &children)
            }
        })
        .map(|root| root.grant_id.clone())
        .collect();
    end_families(ledger, &families, LOST_OWNER_REASON, now)
}

/// Removes each root in `families` with every child grant of it, leaving one
/// history line per grant. Returns whether anything was removed.
fn end_families(ledger: &mut Ledger, families: &BTreeSet<String>, reason: &str, now: u64) -> bool {
    if families.is_empty() {
        return false;
    }
    let mut remember = |owner: &Owner, grant: &str, ticket: Option<u64>| {
        ledger.managed_history.push(History {
            owner: owner.clone(),
            grant_id: Some(grant.to_owned()),
            ticket,
            reason: reason.into(),
            at_unix_ms: now,
            terminal: None,
        });
    };
    ledger.child_grants.retain(|child| {
        let ended = families.contains(&child.root_id);
        if ended {
            remember(&child.owner, &child.grant_id, None);
        }
        !ended
    });
    ledger.managed_roots.retain(|root| {
        let ended = families.contains(&root.grant_id);
        if ended {
            remember(&root.owner, &root.grant_id, Some(root.ticket));
        }
        !ended
    });
    true
}

pub(super) fn settle_waiters(ledger: &mut Ledger, host: &dyn super::Host) -> bool {
    let mut changed = false;
    let mut i = 0;
    while i < ledger.managed_waiters.len() {
        let waiter = &ledger.managed_waiters[i];
        let verdict = if host
            .boot_session()
            .is_some_and(|boot| boot != waiter.owner.boot_session)
        {
            WaiterVerdict::Remove("waiter_owner_lost_before_restart".into())
        } else {
            host.probe_managed_waiter(waiter)
        };
        match verdict {
            WaiterVerdict::Remove(reason) => {
                waiter_remove(ledger, i, &reason);
                changed = true;
            }
            WaiterVerdict::Hold(reason) => {
                if ledger.managed_waiters[i].hold.as_ref() != Some(&reason) {
                    ledger.managed_waiters[i].hold = Some(reason);
                    changed = true;
                }
                i += 1;
            }
            WaiterVerdict::Live => {
                changed |= ledger.managed_waiters[i].hold.take().is_some();
                i += 1;
            }
        }
    }
    changed
}

// An explicit isolated ledger does not require HOME. An implicit ledger
// must already have resolved default_dir() successfully in config.dir().
fn shared_ledger(dir: &Path, shared: Result<PathBuf, AdmissionError>) -> bool {
    shared.is_ok_and(|path| dir == path)
}

// The doctor floor plus a growth estimate per heavy root. This is a start
// check, not a quota. Keep v4 unchanged: a root already holds its estimate
// until verified retirement, including when the end of a child is unknown.
const DISK_FLOOR: u64 = 30 << 30;
const DISK_GROWTH: u64 = 3_000_000_000;

fn disk_refusal(
    dir: &Path,
    ledger: &Ledger,
    owner: &Owner,
    ticket: Option<u64>,
    host: &dyn Host,
    observation: &mut Value,
) -> Option<&'static str> {
    let available = match host.storage_available(dir, owner) {
        Ok(None) => return None,
        Ok(Some(bytes)) => Some(bytes),
        Err(_) => None,
    };
    let device = owner.checkout_identity.0;
    // Legacy entries lack a bound checkout identity. Charge unknown devices
    // conservatively, including the host's diagnostic slot.
    let same_lane_device = |task: &TaskOwner| !matches!(fs::symlink_metadata(&task.lane), Ok(m) if m.is_dir() && m.dev() != device);
    let same_root =
        |work: Work, other: &Owner| work == Work::Heavy && other.checkout_identity.0 == device;
    let older = |other: u64| ticket.is_none_or(|own| other < own);
    let held = ledger
        .managed_roots
        .iter()
        .filter(|root| same_root(root.work, &root.owner))
        .count()
        + ledger
            .entries
            .iter()
            .filter(|entry| entry.task.as_ref().is_none_or(same_lane_device))
            .count();
    let ahead = ledger
        .managed_waiters
        .iter()
        .filter(|w| older(w.ticket) && same_root(w.work, &w.owner))
        .count()
        + ledger
            .waiters
            .iter()
            .filter(|w| w.hold.is_none() && older(w.ticket) && same_lane_device(&w.task))
            .count();
    // Ledger validation bounds both counts. Children subdivide their root.
    let required = DISK_FLOOR + DISK_GROWTH * (held + ahead + 1) as u64;
    observation["storage"] = json!({
        "device":device, "available_bytes":available, "required_bytes":required,
        "floor_bytes":DISK_FLOOR, "growth_per_root_bytes":DISK_GROWTH,
        "held_heavy_roots":held, "earlier_heavy_waiters":ahead,
    });
    match available {
        None => Some("host_storage_available_unknown"),
        Some(bytes) if bytes < required => Some("host_storage_headroom_insufficient"),
        _ => None,
    }
}

pub fn try_acquire_root(
    config: &HostRamConfig,
    request: &RootRequest,
    ticket: Option<u64>,
    host: &dyn Host,
) -> Result<(Value, Attempt), AdmissionError> {
    config.validate()?;
    request.owner.current_path()?;
    host.verify_owner(&request.owner)?;
    if host
        .boot_session()
        .is_some_and(|boot| !boot.eq_ignore_ascii_case(&request.owner.boot_session))
    {
        return Err(rejected("host_ram_owner_boot_session_changed"));
    }
    if !valid_request(request, &config.policy()) {
        return Err(rejected("host_ram_managed_request_invalid"));
    }
    if let Work::Feedback(kind) = request.work {
        host.verify_feedback(&request.owner, kind)?;
    }
    let check_disk = request.work == Work::Heavy && !host.storage_relief(&request.owner);
    let dir = config.dir()?;
    let locked = lock(&dir)?;
    let mut ledger = locked
        .read()?
        .bound(&config.policy())
        .map_err(|mismatch| rejected(mismatch.reason))?;
    // There is no admission wait under this lock. Recheck the current owner
    // while committing the request, then once more at the actual spawn edge.
    host.verify_owner(&request.owner)?;
    if ledger
        .managed_roots
        .iter()
        .any(|root| root.owner == request.owner)
    {
        return Err(rejected("host_ram_owner_already_granted"));
    }
    let initial_position = ledger
        .managed_waiters
        .iter()
        .position(|waiter| waiter.owner == request.owner);
    match (initial_position, ticket) {
        (None, None) => {}
        (Some(i), Some(ticket))
            if ledger.managed_waiters[i].ticket == ticket
                && ledger.managed_waiters[i].bytes == request.bytes
                && ledger.managed_waiters[i].resident_bytes == request.resident_bytes
                && ledger.managed_waiters[i].work == request.work => {}
        _ => return Err(rejected("host_ram_managed_waiter_identity_mismatch")),
    }
    if super::settle(&dir, &mut ledger, None, now_unix_ms(), host) {
        locked.write(&mut ledger)?;
    }
    // Settlement can withdraw a no-longer-live ticket; never silently replace it.
    if ticket.is_some_and(|ticket| {
        !ledger
            .managed_waiters
            .iter()
            .any(|waiter| waiter.ticket == ticket && waiter.owner == request.owner)
    }) {
        return Err(rejected("host_ram_managed_waiter_lost"));
    }
    let position = ledger
        .managed_waiters
        .iter()
        .position(|waiter| waiter.owner == request.owner);
    let memory = host
        .memory_bytes()
        .ok_or_else(|| rejected("host_ram_memsize_unknown"))?;
    let total_budget = budget_bytes(memory, ledger.policy.budget_permille);
    if ledger.policy.feedback.reserved_bytes > total_budget {
        return Err(rejected("host_ram_feedback_reserve_exceeds_budget"));
    }
    let mut ahead = Vec::new();
    let (held, budget, count_full) = match request.work {
        Work::Heavy => {
            ahead.extend(
                ledger
                    .waiters
                    .iter()
                    .filter(|waiter| {
                        waiter.hold.is_none() && ticket.is_none_or(|ticket| waiter.ticket < ticket)
                    })
                    .map(|waiter| (waiter.ticket, waiter.bytes)),
            );
            ahead.extend(
                ledger
                    .managed_waiters
                    .iter()
                    .filter(|waiter| {
                        waiter.work == Work::Heavy
                            && ticket.is_none_or(|ticket| waiter.ticket < ticket)
                    })
                    .map(|waiter| (waiter.ticket, waiter.bytes)),
            );
            (
                ledger.heavy_held_bytes(),
                total_budget - ledger.policy.feedback.reserved_bytes,
                ledger.heavy_root_count().saturating_add(ahead.len())
                    >= ledger.policy.heavy_root_limit(),
            )
        }
        Work::Feedback(_) => {
            ahead.extend(
                ledger
                    .managed_waiters
                    .iter()
                    .filter(|waiter| {
                        matches!(waiter.work, Work::Feedback(_))
                            && ticket.is_none_or(|ticket| waiter.ticket < ticket)
                    })
                    .map(|waiter| (waiter.ticket, waiter.bytes)),
            );
            let count = ledger
                .managed_roots
                .iter()
                .filter(|root| matches!(root.work, Work::Feedback(_)))
                .count();
            (
                feedback_held(&ledger),
                ledger.policy.feedback.reserved_bytes,
                count + ahead.len() >= ledger.policy.feedback.max_roots as usize,
            )
        }
    };
    ahead.sort_unstable();
    let ahead_bytes = ahead
        .iter()
        .fold(0u64, |sum, (_, bytes)| sum.saturating_add(*bytes));
    let mut observation = record("", &request.owner);
    observation["budget"] = json!({"total_bytes": total_budget, "class_bytes": budget,
        "held_bytes": held, "host_held_bytes": ledger.held_bytes(), "feedback_reserved_bytes": ledger.policy.feedback.reserved_bytes,
        "held_roots":ledger.root_count(),"root_limit":ledger.policy.max_root_grants,
        "heavy_roots":ledger.heavy_root_count(),"heavy_root_limit":ledger.policy.heavy_root_limit(),
        "feedback_root_reserve":ledger.policy.feedback.max_roots});
    observation["work"] = json!(request.work);
    observation["requested_bytes"] = json!(request.bytes);
    observation["older_tickets"] =
        json!(ahead.iter().map(|(ticket, _)| ticket).collect::<Vec<_>>());
    if request.bytes > budget {
        if let Some(i) = position {
            waiter_remove(&mut ledger, i, "host_ram_request_exceeds_budget");
            locked.write(&mut ledger)?;
        }
        observation["reason"] = json!("host_ram_request_exceeds_budget");
        return Ok((observation, Attempt::Refused));
    }
    // Probe under the same lock as settlement and publication. Never wait
    // behind a disk shortage: the queue must remain open for reclamation.
    if check_disk
        && let Some(reason) = disk_refusal(
            &dir,
            &ledger,
            &request.owner,
            ticket,
            host,
            &mut observation,
        )
    {
        if let Some(i) = position {
            waiter_remove(&mut ledger, i, reason);
            locked.write(&mut ledger)?;
        }
        observation["reason"] = json!(reason);
        return Ok((observation, Attempt::Refused));
    }
    let availability_blocked = ledger.policy.max_root_grants > super::DEFAULT_MAX_ROOT_GRANTS
        && !super::extra_root_fits(
            ledger.root_count().saturating_add(ahead.len()),
            request.bytes.saturating_add(ahead_bytes),
            host,
        );
    if availability_blocked {
        observation["available_memory_insufficient"] = json!(true);
    }
    if count_full
        || availability_blocked
        || ledger.root_count().saturating_add(ahead.len()) >= ledger.policy.max_root_grants as usize
        || !admits(held.saturating_add(ahead_bytes), request.bytes, budget)
        || ledger.entries.len() + ledger.managed_roots.len() + ahead.len() >= MAX_ENTRIES
    {
        let ticket = match ticket {
            Some(ticket) => ticket,
            None => {
                if ledger.waiters.len() + ledger.managed_waiters.len() >= MAX_WAITERS {
                    observation["reason"] = json!("host_ram_waiters_full");
                    return Ok((observation, Attempt::Refused));
                }
                let ticket = ledger.issue_ticket()?;
                ledger.managed_waiters.push(RootWaiter {
                    ticket,
                    owner: request.owner.clone(),
                    bytes: request.bytes,
                    resident_bytes: request.resident_bytes,
                    work: request.work,
                    enqueued_unix_ms: now_unix_ms(),
                    hold: None,
                });
                locked.write(&mut ledger)?;
                ticket
            }
        };
        observation["reason"] = json!("host_ram_waiting_for_budget_or_older_ticket");
        observation["ticket"] = json!(ticket);
        observation["ledger_revision"] = json!(ledger.revision);
        return Ok((
            observation,
            Attempt::Waiting {
                ticket,
                position: ahead.len(),
                revision: ledger.revision,
            },
        ));
    }
    let ticket = match position {
        Some(i) => {
            let ticket = ledger.managed_waiters[i].ticket;
            waiter_remove(&mut ledger, i, "admitted");
            ticket
        }
        None => ledger.issue_ticket()?,
    };
    let grant_id = format!(
        "root-{}-{}-{}",
        std::process::id(),
        now_unix_ms(),
        SEQUENCE.fetch_add(1, Ordering::SeqCst)
    );
    let max_execution_ms = match request.work {
        Work::Heavy => None,
        Work::Feedback(_) => Some(ledger.policy.feedback.max_execution_ms),
    };
    ledger.managed_roots.push(RootGrant {
        grant_id: grant_id.clone(),
        owner: request.owner.clone(),
        bytes: request.bytes,
        resident_bytes: request.resident_bytes,
        work: request.work,
        ticket,
        state: State::Reserved,
        admitted_unix_ms: now_unix_ms(),
        max_execution_ms,
    });
    locked.write(&mut ledger)?;
    observation["admitted"] = json!(true);
    observation["reason"] = Value::Null;
    observation["ticket"] = json!(ticket);
    observation["grant_id"] = json!(grant_id);
    observation["ledger_revision"] = json!(ledger.revision);
    Ok((
        observation,
        Attempt::Admitted(Lease {
            dir,
            reference: Reference {
                root_id: grant_id.clone(),
                grant_id,
                owner: request.owner.clone(),
            },
            bytes: request.bytes,
            max_execution_ms,
            cancellation_owner_pid: Some(std::process::id()),
        }),
    ))
}

pub fn withdraw_root(
    config: &HostRamConfig,
    owner: &Owner,
    ticket: u64,
    reason: &str,
) -> Result<bool, AdmissionError> {
    let locked = lock(&config.dir()?)?;
    let mut ledger = locked
        .read()?
        .bound(&config.policy())
        .map_err(|mismatch| rejected(mismatch.reason))?;
    let Some(i) = ledger
        .managed_waiters
        .iter()
        .position(|waiter| waiter.ticket == ticket && waiter.owner == *owner)
    else {
        return Ok(false);
    };
    waiter_remove(&mut ledger, i, reason);
    locked.write(&mut ledger)?;
    Ok(true)
}

/// Every attempt and withdrawal is returned even on failure. The caller must
/// persist these records with the failed Task/flight rather than dropping them.
#[derive(Debug)]
pub struct AcquireFailure {
    pub error: AdmissionError,
    pub records: Vec<Value>,
}

// Admission polling is not a sequence of new executions. Keep the first and
// last observation of a stable state, and every state change within a fixed
// evidence budget. Stop/withdraw before another attempt if that budget fills.
const TRACE_RECORD_LIMIT: usize = 64;
const TRACE_BYTE_LIMIT: usize = 256 * 1024;
const TRACE_FINAL_RESERVE: usize = 32 * 1024;

#[derive(Default)]
struct AdmissionTrace {
    records: Vec<Value>,
    attempts: u64,
    coalesced: u64,
}
impl AdmissionTrace {
    fn state(record: &Value) -> Value {
        json!({"admitted":record["admitted"],"reason":record["reason"],"ticket":record["ticket"],
            "budget":record["budget"],"older_tickets":record["older_tickets"]})
    }
    fn observe(&mut self, record: Value) {
        self.attempts += 1;
        let count = self.records.len();
        if count >= 2
            && Self::state(&self.records[count - 1]) == Self::state(&record)
            && Self::state(&self.records[count - 2]) == Self::state(&record)
        {
            self.records[count - 1] = record;
            self.coalesced += 1;
        } else {
            self.records.push(record);
        }
    }
    fn full(&self) -> bool {
        self.records.len() >= TRACE_RECORD_LIMIT - 2
            || serde_json::to_vec(&self.records).map_or(true, |bytes| {
                bytes.len() >= TRACE_BYTE_LIMIT - TRACE_FINAL_RESERVE
            })
    }
    fn finish(mut self) -> Vec<Value> {
        if let Some(last) = self.records.last_mut() {
            last["polling_summary"] = json!({"attempt_count":self.attempts,"coalesced_poll_count":self.coalesced,
                "record_limit":TRACE_RECORD_LIMIT,"byte_limit":TRACE_BYTE_LIMIT,
                "retention":"first_last_and_state_transitions; budget_full_stops_before_next_attempt"});
        }
        self.records
    }
}

pub fn acquire_root(
    config: &HostRamConfig,
    request: &RootRequest,
    deadline: Instant,
    host: &dyn Host,
) -> Result<(Vec<Value>, Lease), AcquireFailure> {
    let started = Instant::now();
    let until = deadline.min(started + Duration::from_millis(config.admission_wait_ms));
    let mut trace = AdmissionTrace::default();
    let mut ticket = None;
    let error = loop {
        if trace.full() {
            break rejected("host_ram_admission_observation_budget_exceeded");
        }
        if let Err(error) = host.verify_owner(&request.owner) {
            break error;
        }
        match try_acquire_root(config, request, ticket, host) {
            Err(error) => break error,
            Ok((mut observation, attempt)) => {
                observation["waited_ms"] = json!(started.elapsed().as_millis() as u64);
                let refusal = observation["reason"]
                    .as_str()
                    .filter(|reason| reason.starts_with("host_storage_"))
                    .map(rejected);
                trace.observe(observation);
                match attempt {
                    Attempt::Admitted(lease) => return Ok((trace.finish(), lease)),
                    Attempt::Refused => {
                        break refusal
                            .unwrap_or_else(|| rejected("host_ram_managed_admission_refused"));
                    }
                    Attempt::Waiting {
                        ticket: waiting, ..
                    } => ticket = Some(waiting),
                }
            }
        }
        if Instant::now() >= until {
            break rejected("host_ram_admission_timeout");
        }
        std::thread::sleep(HEAD_POLL.min(until.saturating_duration_since(Instant::now())));
    };
    let mut records = trace.finish();
    if let Some(ticket) = ticket {
        let result = withdraw_root(config, &request.owner, ticket, &error.to_string());
        records.push(json!({"schema": MANAGED_SCHEMA, "ticket": ticket, "owner": request.owner,
            "withdrawn": result.as_ref().ok(), "error": result.err().map(|error| error.to_string())}));
    }
    Err(AcquireFailure { error, records })
}

fn lookup<'a>(
    ledger: &'a Ledger,
    reference: &Reference,
) -> Result<(&'a Owner, u64, u64, &'a State, &'a RootGrant), AdmissionError> {
    let root = ledger
        .managed_roots
        .iter()
        .find(|root| root.grant_id == reference.root_id)
        .ok_or_else(|| rejected("host_ram_root_grant_missing"))?;
    let result = if reference.grant_id == reference.root_id {
        (&root.owner, root.bytes, root.resident_bytes, &root.state)
    } else {
        let child = ledger
            .child_grants
            .iter()
            .find(|child| {
                child.grant_id == reference.grant_id && child.root_id == reference.root_id
            })
            .ok_or_else(|| rejected("host_ram_child_grant_missing"))?;
        (
            &child.owner,
            child.bytes,
            child.resident_bytes,
            &child.state,
        )
    };
    if *result.0 != reference.owner {
        return Err(rejected("host_ram_grant_owner_mismatch"));
    }
    Ok((result.0, result.1, result.2, result.3, root))
}

/// Verify the entire ancestry at a handoff/spawn edge, including intermediate
/// allocations. A grandparent's held/unknown state must not be hidden by a
/// still-started immediate parent.
fn verify_ancestry(
    ledger: &Ledger,
    reference: &Reference,
    host: &dyn Host,
) -> Result<(), AdmissionError> {
    let mut cursor = reference.clone();
    for _ in 0..=MAX_CHILDREN {
        let (owner, _, _, state, _) = lookup(ledger, &cursor)?;
        if !state.usable() {
            return Err(rejected("host_ram_ancestor_held"));
        }
        owner.current_path()?;
        host.verify_owner(owner)?;
        if cursor.grant_id == cursor.root_id {
            return Ok(());
        }
        let child = ledger
            .child_grants
            .iter()
            .find(|child| child.grant_id == cursor.grant_id)
            .unwrap();
        let parent_owner = if child.parent_id == cursor.root_id {
            &ledger
                .managed_roots
                .iter()
                .find(|root| root.grant_id == cursor.root_id)
                .unwrap()
                .owner
        } else {
            &ledger
                .child_grants
                .iter()
                .find(|grant| grant.grant_id == child.parent_id)
                .ok_or_else(|| rejected("host_ram_parent_missing"))?
                .owner
        };
        let parent = Reference {
            grant_id: child.parent_id.clone(),
            root_id: cursor.root_id.clone(),
            owner: parent_owner.clone(),
        };
        let (_, _, _, parent_state, _) = lookup(ledger, &parent)?;
        if *parent_state != State::Started {
            return Err(rejected("host_ram_parent_not_started_or_held"));
        }
        host.verify_parent(parent_owner, owner)?;
        cursor = parent;
    }
    Err(rejected("host_ram_ancestry_cycle"))
}

/// Checked handoff; the reference can come through a capability, but the
/// current ledger and original owner must still agree. Never unmanaged fallback.
pub fn reopen(
    config: &HostRamConfig,
    reference: &Reference,
    host: &dyn Host,
) -> Result<Lease, AdmissionError> {
    reference.owner.current_path()?;
    host.verify_owner(&reference.owner)?;
    let dir = config.dir()?;
    let locked = lock(&dir)?;
    let ledger = locked
        .read()?
        .bound(&config.policy())
        .map_err(|mismatch| rejected(mismatch.reason))?;
    verify_ancestry(&ledger, reference, host)?;
    let (_, bytes, _, state, root) = lookup(&ledger, reference)?;
    if !root.state.usable() || !state.usable() {
        return Err(rejected("host_ram_grant_held"));
    }
    Ok(Lease {
        dir,
        reference: reference.clone(),
        bytes,
        max_execution_ms: root.max_execution_ms,
        cancellation_owner_pid: None,
    })
}

pub fn borrow_child(
    config: &HostRamConfig,
    parent: &Reference,
    child: Owner,
    bytes: u64,
    resident_bytes: u64,
    host: &dyn Host,
) -> Result<(Value, Lease), AdmissionError> {
    child.current_path()?;
    parent.owner.current_path()?;
    host.verify_owner(&parent.owner)?;
    host.verify_owner(&child)?;
    host.verify_parent(&parent.owner, &child)?;
    if !same_lineage(&parent.owner, &child) || bytes == 0 || resident_bytes > bytes {
        return Err(rejected("host_ram_child_identity_or_budget_invalid"));
    }
    let dir = config.dir()?;
    let locked = lock(&dir)?;
    let mut ledger = locked
        .read()?
        .bound(&config.policy())
        .map_err(|mismatch| rejected(mismatch.reason))?;
    verify_ancestry(&ledger, parent, host)?;
    let (_, parent_bytes, parent_resident, state, root) = lookup(&ledger, parent)?;
    if *state != State::Started || !root.state.usable() {
        return Err(rejected("host_ram_parent_not_started_or_held"));
    }
    if let Work::Feedback(kind) = root.work {
        if child.phase != Phase::Feedback {
            return Err(rejected("host_ram_feedback_heavy_child_refused"));
        }
        host.verify_feedback(&child, kind)?;
    }
    let max_execution_ms = root.max_execution_ms;
    let allocated = ledger
        .child_grants
        .iter()
        .filter(|grant| grant.parent_id == parent.grant_id)
        .try_fold(parent_resident, |sum, grant| sum.checked_add(grant.bytes))
        .ok_or_else(|| rejected("host_ram_child_budget_overflow"))?;
    if !admits(allocated, bytes, parent_bytes) {
        return Err(rejected("host_ram_parent_budget_exceeded"));
    }
    if ledger.child_grants.len() >= MAX_CHILDREN {
        return Err(rejected("host_ram_child_grants_full"));
    }
    if ledger.child_grants.iter().any(|grant| grant.owner == child) {
        return Err(rejected("host_ram_child_owner_already_granted"));
    }
    let grant_id = format!(
        "child-{}-{}-{}",
        std::process::id(),
        now_unix_ms(),
        SEQUENCE.fetch_add(1, Ordering::SeqCst)
    );
    ledger.child_grants.push(ChildGrant {
        grant_id: grant_id.clone(),
        root_id: parent.root_id.clone(),
        parent_id: parent.grant_id.clone(),
        owner: child.clone(),
        bytes,
        resident_bytes,
        state: State::Reserved,
    });
    locked.write(&mut ledger)?;
    let mut observation = record("", &child);
    observation["admitted"] = json!(true);
    observation["grant_id"] = json!(grant_id);
    observation["root_id"] = json!(parent.root_id);
    observation["parent_id"] = json!(parent.grant_id);
    observation["host_added_bytes"] = json!(0);
    observation["allocated_bytes"] = json!(bytes);
    observation["ledger_revision"] = json!(ledger.revision);
    Ok((
        observation,
        Lease {
            dir,
            reference: Reference {
                grant_id,
                root_id: parent.root_id.clone(),
                owner: child,
            },
            bytes,
            max_execution_ms,
            cancellation_owner_pid: Some(std::process::id()),
        },
    ))
}

/// Durably records possible spawn *before* the supervisor starts the child.
/// Cancellation/owner drift after acquisition blocks here. A failure after this
/// point is Unknown until the supervisor/recovery confirms all children ended.
pub fn begin(lease: &Lease, host: &dyn Host) -> Result<Value, AdmissionError> {
    lease.reference.owner.current_path()?;
    host.verify_owner(&lease.reference.owner)?;
    let locked = lock(&lease.dir)?;
    let mut ledger = locked
        .read()?
        .existing()?
        .ok_or_else(|| rejected("host_ram_ledger_absent"))?;
    verify_ancestry(&ledger, &lease.reference, host)?;
    let (_, _, _, state, root) = lookup(&ledger, &lease.reference)?;
    if *state != State::Reserved || !root.state.usable() {
        return Err(rejected("host_ram_grant_not_reserved"));
    }
    if lease.reference.grant_id != lease.reference.root_id {
        let child = ledger
            .child_grants
            .iter()
            .find(|child| child.grant_id == lease.reference.grant_id)
            .unwrap();
        let parent_owner = if child.parent_id == root.grant_id {
            &root.owner
        } else {
            &ledger
                .child_grants
                .iter()
                .find(|grant| grant.grant_id == child.parent_id)
                .ok_or_else(|| rejected("host_ram_parent_missing"))?
                .owner
        };
        let parent_state = if child.parent_id == root.grant_id {
            &root.state
        } else {
            &ledger
                .child_grants
                .iter()
                .find(|grant| grant.grant_id == child.parent_id)
                .unwrap()
                .state
        };
        if *parent_state != State::Started {
            return Err(rejected("host_ram_parent_not_started_or_held"));
        }
        host.verify_owner(parent_owner)?;
        host.verify_parent(parent_owner, &lease.reference.owner)?;
    }
    if lease.reference.grant_id == lease.reference.root_id {
        ledger
            .managed_roots
            .iter_mut()
            .find(|root| root.grant_id == lease.reference.root_id)
            .unwrap()
            .state = State::Started;
    } else {
        ledger
            .child_grants
            .iter_mut()
            .find(|child| child.grant_id == lease.reference.grant_id)
            .unwrap()
            .state = State::Started;
    }
    locked.write(&mut ledger)?;
    Ok(
        json!({"schema": MANAGED_SCHEMA, "grant": lease.reference, "state": "started", "ledger_revision": ledger.revision}),
    )
}

/// End/hold exactly this allocation. Ending a parent while any child allocation
/// survives is refused, even if the outer command exited. Recovery must close
/// children (using their original evidence binding), then the parent.
pub fn finish(
    lease: &Lease,
    completion: Completion,
    host: &dyn Host,
) -> Result<Value, AdmissionError> {
    let locked = lock(&lease.dir)?;
    let mut ledger = locked
        .read()?
        .existing()?
        .ok_or_else(|| rejected("host_ram_ledger_absent"))?;
    let (_, _, _, state, _) = lookup(&ledger, &lease.reference)?;
    let (reason, terminal, release) = match completion {
        Completion::NotStarted => {
            if lease.cancellation_owner_pid != Some(std::process::id()) {
                return Err(rejected(
                    "host_ram_unstarted_release_requires_original_handle",
                ));
            }
            if *state != State::Reserved {
                return Err(rejected("host_ram_started_grant_cannot_be_unstarted"));
            }
            ("not_started".to_string(), None, true)
        }
        Completion::Ended(terminal) => {
            if !text_valid(&terminal.reference, 4096)
                || !digest_valid(&terminal.bytes_digest)
                || !text_valid(&terminal.observation_scope, 256)
            {
                return Err(rejected("host_ram_terminal_invalid"));
            }
            host.verify_terminal(&lease.reference.owner, &terminal)?;
            ("termination_confirmed".to_string(), Some(terminal), true)
        }
        Completion::Unknown(reason) => {
            if !text_valid(&reason, 1024) {
                return Err(rejected("host_ram_hold_reason_invalid"));
            }
            (reason, None, false)
        }
    };
    if release
        && ledger
            .child_grants
            .iter()
            .any(|child| child.parent_id == lease.reference.grant_id)
    {
        return Err(rejected("host_ram_child_allocations_still_held"));
    }
    let root = lease.reference.grant_id == lease.reference.root_id;
    if root {
        let i = ledger
            .managed_roots
            .iter()
            .position(|root| root.grant_id == lease.reference.grant_id)
            .unwrap();
        if release {
            ledger.managed_roots.remove(i);
        } else {
            ledger.managed_roots[i].state = State::Held(reason.clone());
        }
    } else {
        let i = ledger
            .child_grants
            .iter()
            .position(|child| child.grant_id == lease.reference.grant_id)
            .unwrap();
        if release {
            ledger.child_grants.remove(i);
        } else {
            ledger.child_grants[i].state = State::Held(reason.clone());
        }
    }
    ledger.managed_history.push(History {
        owner: lease.reference.owner.clone(),
        grant_id: Some(lease.reference.grant_id.clone()),
        ticket: None,
        reason: reason.clone(),
        at_unix_ms: now_unix_ms(),
        terminal,
    });
    locked.write(&mut ledger)?;
    Ok(
        json!({"schema": MANAGED_SCHEMA, "grant": lease.reference, "released": release,
        "reason": reason, "host_held_bytes": ledger.held_bytes(), "ledger_revision": ledger.revision}),
    )
}

/// Opens an original held grant for recovery. This does not authorize spawning
/// or release: only `finish(Ended)` with verified original termination evidence
/// can release it. A newer epoch, nonce or owner cannot select the old grant.
pub fn recovery_lease(
    config: &HostRamConfig,
    reference: &Reference,
) -> Result<Lease, AdmissionError> {
    let dir = config.dir()?;
    let locked = lock(&dir)?;
    let ledger = locked
        .read()?
        .bound(&config.policy())
        .map_err(|mismatch| rejected(mismatch.reason))?;
    let (_, bytes, _, _, root) = lookup(&ledger, reference)?;
    Ok(Lease {
        dir,
        reference: reference.clone(),
        bytes,
        max_execution_ms: root.max_execution_ms,
        cancellation_owner_pid: None,
    })
}

#[cfg(test)]
mod tests;
