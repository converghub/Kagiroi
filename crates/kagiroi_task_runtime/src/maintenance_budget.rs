//! Explicit, per-pass maintenance admission budget. Accounting never grants
//! permission to remove data; callers must still apply all retirement guards.
use crate::TaskError;
use serde_json::{Value, json};
use std::cell::Cell;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

/// What a lifecycle child leaves of its time, before the deadline at which
/// its supervisor stops it, to finish the operation in progress and save its
/// journal and result (#195). Without it the child's own deadline (its
/// `--max-seconds`, counted from after its interpreter started) fell after
/// the supervisor's: a child that ran out of time was killed with no result,
/// and its Task failed (`timed_out`) instead of keeping the work for a later
/// reclamation. It shortens the child's time; no deadline is extended.
pub(crate) const CHILD_RECORD_RESERVE: Duration = Duration::from_secs(5);

/// The clock the lifecycle child stamps its sections with (macOS:
/// `CLOCK_UPTIME_RAW`, elsewhere `CLOCK_MONOTONIC`), in nanoseconds, so a
/// child's start, sections and result lie on the runtime's own time line
/// (#195). None when the clock cannot be read.
pub(crate) fn clock_ns() -> Option<u64> {
    #[cfg(target_os = "macos")]
    let clock = libc::CLOCK_UPTIME_RAW;
    #[cfg(not(target_os = "macos"))]
    let clock = libc::CLOCK_MONOTONIC;
    let mut now = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    // SAFETY: clock_gettime writes one timespec this function owns.
    if unsafe { libc::clock_gettime(clock, &mut now) } != 0 {
        return None;
    }
    u64::try_from(now.tv_sec)
        .ok()?
        .checked_mul(1_000_000_000)?
        .checked_add(u64::try_from(now.tv_nsec).ok()?)
}

#[derive(Clone, Copy, Debug)]
pub struct MaintenanceLimits {
    pub max_tasks: u64,
    pub max_hash_bytes: u64,
    pub max_entries: u64,
    pub max_duration: Duration,
}
impl Default for MaintenanceLimits {
    fn default() -> Self {
        Self {
            max_tasks: 8,
            max_hash_bytes: 1 << 30,
            max_entries: 100_000,
            max_duration: Duration::from_secs(30),
        }
    }
}
#[cfg(test)]
thread_local! { pub(crate) static EXPIRED: Cell<bool> = const { Cell::new(false) }; }
pub struct MaintenanceBudget {
    limits: MaintenanceLimits,
    started: Instant,
    stop: Arc<AtomicBool>,
    tasks: Rc<Cell<u64>>,
    bytes: Rc<Cell<u64>>,
    entries: Rc<Cell<u64>>,
    proof: Rc<ProofReserve>,
    proof_only: bool,
    exhausted: Rc<Cell<Option<&'static str>>>,
}
struct ProofReserve {
    started: Instant,
    max_duration: Duration,
    max_hash_bytes: u64,
    max_entries: u64,
    deadline_grace: Duration,
    bytes: Rc<Cell<u64>>,
    entries: Rc<Cell<u64>>,
    exhausted: Rc<Cell<Option<&'static str>>>,
}
impl Default for MaintenanceBudget {
    fn default() -> Self {
        Self::new(
            MaintenanceLimits::default(),
            Arc::new(AtomicBool::new(false)),
        )
    }
}
impl MaintenanceBudget {
    pub fn new(limits: MaintenanceLimits, stop: Arc<AtomicBool>) -> Self {
        let started = Instant::now();
        Self {
            limits,
            started,
            stop,
            tasks: Rc::new(Cell::new(0)),
            bytes: Rc::new(Cell::new(0)),
            entries: Rc::new(Cell::new(0)),
            proof: Rc::new(ProofReserve {
                started,
                max_duration: limits.max_duration.saturating_add(Duration::from_secs(15)),
                max_hash_bytes: 128 << 20,
                max_entries: 8192,
                deadline_grace: Duration::from_secs(15),
                bytes: Rc::new(Cell::new(0)),
                entries: Rc::new(Cell::new(0)),
                exhausted: Rc::new(Cell::new(None)),
            }),
            proof_only: false,
            exhausted: Rc::new(Cell::new(None)),
        }
    }
    #[cfg(test)]
    pub(crate) fn request_stop(&self) {
        self.stop.store(true, Ordering::SeqCst);
    }
    pub fn check(&self) -> Result<(), TaskError> {
        // #160 E11a review 4: a test's fault injection expires every budget
        // of the pass at once, as the shared absolute deadline would.
        #[cfg(test)]
        if EXPIRED.with(Cell::get) {
            return Err(TaskError::BudgetExceeded("maintenance_elapsed".into()));
        }
        if let Some(reason) = self.exhausted.get() {
            return Err(TaskError::BudgetExceeded(reason.into()));
        }
        if self.stop.load(Ordering::SeqCst) {
            return Err(TaskError::Rejected("maintenance_stop_requested".into()));
        }
        if self.started.elapsed() >= self.limits.max_duration {
            return Err(TaskError::BudgetExceeded("maintenance_elapsed".into()));
        }
        Ok(())
    }
    fn charge(
        &self,
        counter: &Cell<u64>,
        amount: u64,
        maximum: u64,
        name: &'static str,
    ) -> Result<(), TaskError> {
        self.check()?;
        let next = counter
            .get()
            .checked_add(amount)
            .filter(|n| *n <= maximum)
            .ok_or_else(|| {
                self.exhausted.set(Some(name));
                TaskError::BudgetExceeded(format!("maintenance_{name}"))
            })?;
        counter.set(next);
        Ok(())
    }
    pub fn task(&self) -> Result<(), TaskError> {
        self.charge(&self.tasks, 1, self.limits.max_tasks, "tasks")
    }
    pub fn hash_bytes(&self, amount: u64) -> Result<(), TaskError> {
        self.charge(
            &self.bytes,
            amount,
            self.limits.max_hash_bytes,
            "hash_bytes",
        )
    }
    pub fn entries(&self, amount: u64) -> Result<(), TaskError> {
        self.charge(&self.entries, amount, self.limits.max_entries, "entries")
    }
    /// Entry units charged so far (for a record of where they went).
    pub(crate) fn entries_used(&self) -> u64 {
        self.entries.get()
    }
    pub fn deadline(&self) -> Instant {
        self.started + self.limits.max_duration
    }
    pub fn stopped(&self) -> bool {
        self.check().is_err()
    }
    /// Whether a plan child and then an apply child could both be admitted
    /// now (#160 E11a review 1), with at least these entry units each and
    /// this many seconds after the record reserve. Charges nothing.
    pub(crate) fn admits_two_children(
        &self,
        min_plan_entries: u64,
        min_apply_entries: u64,
        min_seconds: u64,
    ) -> bool {
        if self.proof_only || self.check_effect().is_err() {
            return false;
        }
        let entries = self.limits.max_entries.saturating_sub(self.entries.get());
        let plan = (entries / 2).min(25_000);
        let apply = ((entries - plan) / 2).min(25_000);
        let bytes = self.limits.max_hash_bytes.saturating_sub(self.bytes.get());
        let plan_bytes = (bytes / 2).min(256 << 20);
        let apply_bytes = ((bytes - plan_bytes) / 2).min(256 << 20);
        let seconds = self
            .deadline()
            .saturating_duration_since(Instant::now())
            .saturating_sub(CHILD_RECORD_RESERVE)
            .as_secs();
        plan >= min_plan_entries
            && apply >= min_apply_entries
            && plan_bytes > 0
            && apply_bytes > 0
            && seconds >= min_seconds
    }
    /// Reserve a bounded child allowance before launching it. Never refund an
    /// unverified child's usage, including killed or unknown-outcome children.
    pub fn reserve_child(&self) -> Result<(u64, u64), TaskError> {
        if self.proof_only {
            return Err(TaskError::Rejected(
                "maintenance_proof_reserve_no_effects".into(),
            ));
        }
        let bytes =
            (self.limits.max_hash_bytes.saturating_sub(self.bytes.get()) / 2).min(256 << 20);
        let entries = (self.limits.max_entries.saturating_sub(self.entries.get()) / 2).min(25_000);
        if bytes == 0 || entries == 0 {
            return Err(TaskError::BudgetExceeded(
                "maintenance_child_allowance".into(),
            ));
        }
        self.hash_bytes(bytes)?;
        self.entries(entries)?;
        Ok((bytes, entries))
    }

    /// Precharge a fixed evidence-only slice inside this pass's ordinary byte
    /// and entry caps, before the caller admits its effect. A failed reservation
    /// issues no slice and changes neither counter; the caller must treat that
    /// result as NotStarted, not begin the effect and retry its evidence later.
    /// A successful reservation is never refunded, including unused allowance.
    ///
    /// The returned slice can finish only already-admitted evidence after a new
    /// stop or exhaustion of the ordinary budget. It cannot authorize effects,
    /// children, new tasks, or further slices. Its absolute deadline is exactly
    /// the parent's original deadline, with no added grace or restart on reuse.
    /// Blocking syscall latency is not guaranteed; expiry does not imply that
    /// an interrupted publication is safely resumable. This method itself grants
    /// no evidence provenance, persistence, or mutation authority.
    pub(crate) fn reserve_evidence_slice(
        &self,
        bytes: u64,
        entries: u64,
    ) -> Result<Self, TaskError> {
        self.check_effect()?;
        self.started
            .checked_add(self.limits.max_duration)
            .ok_or_else(|| TaskError::Rejected("maintenance_evidence_deadline_invalid".into()))?;
        let next_bytes = self
            .bytes
            .get()
            .checked_add(bytes)
            .filter(|next| *next <= self.limits.max_hash_bytes)
            .ok_or_else(|| {
                self.exhausted.set(Some("hash_bytes"));
                TaskError::BudgetExceeded("maintenance_hash_bytes".into())
            })?;
        let next_entries = self
            .entries
            .get()
            .checked_add(entries)
            .filter(|next| *next <= self.limits.max_entries)
            .ok_or_else(|| {
                self.exhausted.set(Some("entries"));
                TaskError::BudgetExceeded("maintenance_entries".into())
            })?;
        let used_bytes = Rc::new(Cell::new(0));
        let used_entries = Rc::new(Cell::new(0));
        let exhausted = Rc::new(Cell::new(None));
        // This is deliberately not self.proof: the legacy independent reserve
        // must not supply quota or grace to this parent-charged slice. Sharing
        // this limited reserve with aliases prevents evidence_reserve() from
        // expanding a slice's quota or minting a fresh allowance/deadline.
        let proof = Rc::new(ProofReserve {
            started: self.started,
            max_duration: self.limits.max_duration,
            max_hash_bytes: bytes,
            max_entries: entries,
            deadline_grace: Duration::ZERO,
            bytes: used_bytes.clone(),
            entries: used_entries.clone(),
            exhausted: exhausted.clone(),
        });
        let slice = Self {
            limits: MaintenanceLimits {
                max_tasks: 0,
                max_hash_bytes: bytes,
                max_entries: entries,
                max_duration: self.limits.max_duration,
            },
            started: self.started,
            stop: Arc::new(AtomicBool::new(false)),
            tasks: Rc::new(Cell::new(0)),
            bytes: used_bytes,
            entries: used_entries,
            proof,
            proof_only: true,
            exhausted,
        };
        // MaintenanceBudget uses Rc/Cell and cannot cross threads. Recheck the
        // externally shared stop/deadline immediately before the indivisible
        // counter commit; no fallible work remains between the two updates.
        self.check_effect()?;
        self.bytes.set(next_bytes);
        self.entries.set(next_entries);
        Ok(slice)
    }

    /// Independent, shared pass-wide reserve for mandatory records only. A
    /// stop/elapsed request cannot erase custody of a child already started.
    /// This reserve never permits a child, scratch cleanup, or a new attempt.
    /// Called on a precharged evidence slice, this only aliases that same slice:
    /// it does not access the independent reserve or add quota/deadline grace.
    pub(crate) fn evidence_reserve(&self) -> Self {
        Self {
            limits: MaintenanceLimits {
                max_tasks: 0,
                max_hash_bytes: self.proof.max_hash_bytes,
                max_entries: self.proof.max_entries,
                max_duration: self.proof.max_duration,
            },
            started: self.proof.started,
            stop: Arc::new(AtomicBool::new(false)),
            tasks: Rc::new(Cell::new(0)),
            bytes: self.proof.bytes.clone(),
            entries: self.proof.entries.clone(),
            proof: self.proof.clone(),
            proof_only: true,
            exhausted: self.proof.exhausted.clone(),
        }
    }
    pub(crate) fn check_effect(&self) -> Result<(), TaskError> {
        if self.proof_only {
            return Err(TaskError::Rejected(
                "maintenance_proof_reserve_no_effects".into(),
            ));
        }
        self.check()
    }
    /// The whole seconds a lifecycle child may run before it stops itself
    /// (its `--max-seconds`, at most 600): the time to this budget's deadline,
    /// where its supervisor stops it, less [`CHILD_RECORD_RESERVE`] (#195).
    pub(crate) fn child_seconds(&self) -> Result<u64, TaskError> {
        self.check_effect()?;
        let seconds = self
            .deadline()
            .saturating_duration_since(Instant::now())
            .saturating_sub(CHILD_RECORD_RESERVE)
            .as_secs();
        if seconds == 0 {
            return Err(TaskError::BudgetExceeded("maintenance_child_time".into()));
        }
        Ok(seconds.min(600))
    }
    pub fn record(&self) -> Value {
        json!({"tasks":self.tasks.get(), "hash_bytes":self.bytes.get(), "entries":self.entries.get(),
            "elapsed_ms":self.started.elapsed().as_millis(), "stop_requested":self.stop.load(Ordering::SeqCst),
            "limits":{"tasks":self.limits.max_tasks,"hash_bytes":self.limits.max_hash_bytes,
                "entries":self.limits.max_entries,"elapsed_ms":self.limits.max_duration.as_millis()},
            "child_quota_accounting":"reserved_no_refund",
            "proof_reserve":{"hash_bytes":self.proof.bytes.get(),"entries":self.proof.entries.get(),"max_hash_bytes":self.proof.max_hash_bytes,"max_entries":self.proof.max_entries,"pass_deadline_grace_ms":self.proof.deadline_grace.as_millis(),"shared_deadline":true},
            "acceptance_eligible":false})
    }
}

impl MaintenanceBudget {
    /// Reads through one non-following descriptor with bounded chunk accounting.
    /// Read bytes are conservatively charged even when the caller only parses.
    pub(crate) fn read(&self, path: &std::path::Path, max: u64) -> Result<Vec<u8>, TaskError> {
        self.read_with_size_error(path, max, "maintenance_file_identity_invalid")
    }

    fn read_with_size_error(
        &self,
        path: &std::path::Path,
        max: u64,
        size_error: &'static str,
    ) -> Result<Vec<u8>, TaskError> {
        use std::io::Read;
        use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
        self.entries(1)?;
        let mut file = std::fs::OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC | libc::O_NONBLOCK)
            .open(path)
            // #239 #320: a record that cannot be opened is named (its file
            // name only), so that a hold says which record it lacks.
            .map_err(|error| {
                let name = path.file_name().map_or_else(
                    || path.display().to_string(),
                    |name| name.to_string_lossy().into_owned(),
                );
                TaskError::Io(format!("{name}: {error}"))
            })?;
        let before = file.metadata()?;
        if !before.is_file() || before.nlink() != 1 {
            return Err(TaskError::Rejected(
                "maintenance_file_identity_invalid".into(),
            ));
        }
        if before.len() > max {
            return Err(TaskError::Rejected(size_error.into()));
        }
        let mut bytes = Vec::new();
        let mut chunk = [0u8; 65536];
        while (bytes.len() as u64) < before.len() {
            let wanted = (before.len() - bytes.len() as u64).min(chunk.len() as u64) as usize;
            // Reserve before touching file contents; never over-read a small
            // remaining quota and only discover the violation afterwards.
            self.hash_bytes(wanted as u64)?;
            let n = file.read(&mut chunk[..wanted])?;
            if n == 0 {
                return Err(TaskError::Rejected("maintenance_file_changed".into()));
            }
            bytes.extend_from_slice(&chunk[..n]);
        }
        let after = file.metadata()?;
        let path_after = std::fs::symlink_metadata(path)?;
        if path_after.dev() != after.dev()
            || path_after.ino() != after.ino()
            || !path_after.is_file()
            || before.len() != after.len()
            || before.mtime_nsec() != after.mtime_nsec()
            || before.mtime() != after.mtime()
            || before.ctime() != after.ctime()
            || before.ctime_nsec() != after.ctime_nsec()
            || after.nlink() != 1
        {
            return Err(TaskError::Rejected("maintenance_file_changed".into()));
        }
        self.check()?;
        Ok(bytes)
    }
    pub(crate) fn digest(&self, bytes: &[u8]) -> Result<String, TaskError> {
        self.hash_bytes(bytes.len() as u64)?;
        Ok(crate::sha256(bytes))
    }
    pub(crate) fn verify_ref(
        &self,
        dir: &std::path::Path,
        item: &crate::ArtifactRefV1,
    ) -> Result<Vec<u8>, TaskError> {
        if item.name.contains('/') || !crate::patch::path_is_safe(&item.name) {
            return Err(TaskError::Rejected(
                "maintenance_artifact_name_forbidden".into(),
            ));
        }
        let bytes = self.read_with_size_error(
            &dir.join(&item.name),
            item.bytes,
            "maintenance_artifact_digest_mismatch",
        )?;
        if bytes.len() as u64 != item.bytes || self.digest(&bytes)? != item.sha256 {
            return Err(TaskError::Rejected(
                "maintenance_artifact_digest_mismatch".into(),
            ));
        }
        self.check()?;
        Ok(bytes)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn byte_reservation_fails_before_reading_and_stays_exhausted() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("artifact");
        std::fs::write(&path, b"12345678").unwrap();
        let budget = MaintenanceBudget::new(
            MaintenanceLimits {
                max_hash_bytes: 7,
                ..Default::default()
            },
            Arc::new(AtomicBool::new(false)),
        );
        assert!(matches!(
            budget.read(&path, 8),
            Err(TaskError::BudgetExceeded(_))
        ));
        assert_eq!(budget.record()["hash_bytes"], 0);
        assert!(budget.check().is_err());
    }
    #[test]
    fn replaced_artifact_lengths_and_digests_keep_the_mismatch_reason() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("artifact");
        let item = crate::ArtifactRefV1 {
            name: "artifact".into(),
            sha256: crate::sha256(b"original"),
            bytes: 8,
        };
        for replacement in [b"longer replacement".as_slice(), b"short", b"modified"] {
            std::fs::write(&path, replacement).unwrap();
            let budget = MaintenanceBudget::default();
            assert!(matches!(
                budget.verify_ref(tmp.path(), &item),
                Err(TaskError::Rejected(reason))
                    if reason == "maintenance_artifact_digest_mismatch"
            ));
            if replacement.len() as u64 > item.bytes {
                assert_eq!(budget.record()["hash_bytes"], 0);
            }
        }
        // Identity violations remain distinct, even when length also differs.
        std::fs::write(&path, b"longer replacement").unwrap();
        std::fs::hard_link(&path, tmp.path().join("alias")).unwrap();
        assert!(matches!(
            MaintenanceBudget::default().verify_ref(tmp.path(), &item),
            Err(TaskError::Rejected(reason)) if reason == "maintenance_file_identity_invalid"
        ));
    }

    #[test]
    fn child_reservations_are_charged_without_refund() {
        let budget = MaintenanceBudget::new(
            MaintenanceLimits {
                max_hash_bytes: 1024,
                max_entries: 100,
                ..Default::default()
            },
            Arc::new(AtomicBool::new(false)),
        );
        assert_eq!(budget.reserve_child().unwrap(), (512, 50));
        assert_eq!(budget.reserve_child().unwrap(), (256, 25));
        assert_eq!(budget.record()["hash_bytes"], 768);
        assert_eq!(budget.record()["entries"], 75);
    }
    #[test]
    fn evidence_reserves_share_counters_and_absolute_deadline_after_stop() {
        let budget = MaintenanceBudget::default();
        let first = budget.evidence_reserve();
        first.hash_bytes(17).unwrap();
        budget.request_stop();
        let second = budget.evidence_reserve();
        assert_eq!(first.deadline(), second.deadline());
        assert_eq!(second.record()["hash_bytes"], 17);
        assert!(second.check().is_ok());
        assert!(second.check_effect().is_err());
        assert!(second.reserve_child().is_err());
    }

    /// #195: a lifecycle child's own deadline (`--max-seconds`, counted from
    /// its start, which is later than now) ends at least the record reserve
    /// before the deadline at which its supervisor stops it; a budget with no
    /// more than the reserve left starts no child.
    #[test]
    fn a_child_stops_itself_before_its_supervisor_stops_it() {
        let budget = |seconds: u64| {
            MaintenanceBudget::new(
                MaintenanceLimits {
                    max_duration: Duration::from_secs(seconds),
                    ..Default::default()
                },
                Arc::new(AtomicBool::new(false)),
            )
        };
        let thirty = budget(30);
        let child = thirty.child_seconds().unwrap();
        assert!((24..=25).contains(&child), "{child}");
        assert!(
            Instant::now() + Duration::from_secs(child) + CHILD_RECORD_RESERVE
                <= thirty.deadline() + Duration::from_millis(1)
        );
        assert!(matches!(
            budget(5).child_seconds(),
            Err(TaskError::BudgetExceeded(reason)) if reason == "maintenance_child_time"
        ));
        assert_eq!(budget(3600).child_seconds().unwrap(), 600);
        let first = clock_ns().unwrap();
        assert!(clock_ns().unwrap() >= first);
    }

    fn slice_parent(bytes: u64, entries: u64) -> MaintenanceBudget {
        MaintenanceBudget::new(
            MaintenanceLimits {
                max_hash_bytes: bytes,
                max_entries: entries,
                ..Default::default()
            },
            Arc::new(AtomicBool::new(false)),
        )
    }

    #[test]
    fn evidence_slices_precharge_parent_caps_without_refund() {
        let parent = slice_parent(100, 10);
        let used = |budget: &MaintenanceBudget| {
            let record = budget.record();
            (
                record["hash_bytes"].as_u64().unwrap(),
                record["entries"].as_u64().unwrap(),
            )
        };
        let first = parent.reserve_evidence_slice(40, 5).unwrap();
        assert_eq!(used(&parent), (40, 5));
        first.hash_bytes(7).unwrap();
        first.entries(2).unwrap();
        assert_eq!(used(&first), (7, 2));
        drop(first);
        assert_eq!(used(&parent), (40, 5));
        let second = parent.reserve_evidence_slice(60, 5).unwrap();
        assert!(matches!(
            parent.hash_bytes(1),
            Err(TaskError::BudgetExceeded(_))
        ));
        // A slice finishes inside its already-charged allowance even after the
        // ordinary budget exhausts; consumption does not double bill.
        second.hash_bytes(60).unwrap();
        second.entries(5).unwrap();
        assert!(matches!(
            second.entries(1),
            Err(TaskError::BudgetExceeded(_))
        ));
        assert_eq!(used(&parent), (100, 10));
    }

    #[test]
    fn evidence_slice_checks_stop_before_admission_but_can_finish_after_stop() {
        let stopped = slice_parent(100, 10);
        stopped.request_stop();
        assert!(matches!(stopped.reserve_evidence_slice(20, 2),
            Err(TaskError::Rejected(reason)) if reason == "maintenance_stop_requested"));
        assert_eq!(stopped.record()["hash_bytes"], 0);
        assert_eq!(stopped.record()["entries"], 0);

        let parent = slice_parent(100, 10);
        let evidence = parent.reserve_evidence_slice(20, 2).unwrap();
        parent.request_stop();
        assert!(parent.check().is_err());
        evidence.check().unwrap();
        evidence.hash_bytes(20).unwrap();
        evidence.entries(2).unwrap();
        assert_eq!(parent.record()["hash_bytes"], 20);
        assert_eq!(parent.record()["entries"], 2);
        assert_eq!(evidence.record()["stop_requested"], false);
        assert!(matches!(
            evidence.hash_bytes(1),
            Err(TaskError::BudgetExceeded(_))
        ));
    }

    #[test]
    fn evidence_slice_cannot_start_effects_children_tasks_or_nested_slices() {
        let parent = slice_parent(100, 10);
        let evidence = parent.reserve_evidence_slice(20, 2).unwrap();
        assert!(
            matches!(evidence.check_effect(), Err(TaskError::Rejected(reason))
            if reason == "maintenance_proof_reserve_no_effects")
        );
        assert!(matches!(
            evidence.reserve_child(),
            Err(TaskError::Rejected(_))
        ));
        assert!(matches!(
            evidence.child_seconds(),
            Err(TaskError::Rejected(_))
        ));
        assert!(matches!(
            evidence.reserve_evidence_slice(1, 1),
            Err(TaskError::Rejected(_))
        ));
        assert_eq!(evidence.record()["hash_bytes"], 0);
        assert_eq!(evidence.record()["entries"], 0);
        assert_eq!(parent.record()["hash_bytes"], 20);
        assert_eq!(parent.record()["entries"], 2);
        assert!(matches!(evidence.task(), Err(TaskError::BudgetExceeded(_))));
        assert_eq!(evidence.record()["tasks"], 0);
        // The independent legacy reserve cannot be repurposed into a slice.
        assert!(matches!(
            parent.evidence_reserve().reserve_evidence_slice(1, 1),
            Err(TaskError::Rejected(_))
        ));
    }

    #[test]
    fn evidence_slices_never_extend_or_restart_the_parent_deadline() {
        let parent = slice_parent(100, 10);
        let mut slice = parent.reserve_evidence_slice(20, 2).unwrap();
        assert_eq!(slice.deadline(), parent.deadline());
        assert_eq!(slice.evidence_reserve().deadline(), parent.deadline());
        // Only the fixture's clock origin moves: no sleep.
        slice.started = Instant::now() - slice.limits.max_duration;
        assert!(
            matches!(slice.check(), Err(TaskError::BudgetExceeded(reason))
            if reason == "maintenance_elapsed")
        );
        let mut expired = slice_parent(100, 10);
        expired.started = Instant::now() - expired.limits.max_duration;
        assert!(matches!(expired.reserve_evidence_slice(20, 2),
            Err(TaskError::BudgetExceeded(reason)) if reason == "maintenance_elapsed"));
        assert_eq!(expired.record()["hash_bytes"], 0);
    }
}
