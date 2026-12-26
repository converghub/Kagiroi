#![cfg_attr(not(test), no_std)]

extern crate alloc;

mod arch;
mod log;

#[allow(unused_macros)]
#[cfg(not(test))]
macro_rules! serial_println {
    ($($arg:tt)*) => {
        $crate::serial::write_line(format_args!($($arg)*));
    };
}

#[allow(unused_macros)]
#[cfg(test)]
macro_rules! serial_println {
    ($($arg:tt)*) => {
        let _ = format_args!($($arg)*);
    };
}

// Declared after the logging macros so StorageOS core modules can use them.
#[path = "core/mod.rs"]
mod storage_core;

use abi::bootchk::BootchkOk;
use abi::capability::CapabilityInfoV1;
use abi::pgfault;
use abi::storage::{
    StorageCommitReceiptV1, StorageCommitWitnessV1, StorageCorruptionReportV1, StorageOpcode,
    StorageReplayReceiptV1,
};
use abi::virtio::{BootVirtioDevice, BootVirtioHeader, BootVirtioPciConfig};
use alloc::format;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, Ordering as AtomicOrdering};
use core::{cell::UnsafeCell, fmt::Write};
use heapless::String;
use kagiroi_rt::wait::wait as wait_for;
use libos_common::bootinfo::{BootInfo, bootinfo_base};
use libos_common::cap::Rights;
use libos_common::lease::{Lease, LeaseNotice, LeasePoller};
use libos_common::resid::ResId;
use libos_common::task::WaitSet;
use libos_common::task::{Poll as TaskPoll, Task};
use libos_common::{Error, Result};
use memoryos::pager;

use host::{
    ResumeContext, exo_set_resume_with_context, refresh_storage_pid_cache, storage_pid_cached,
};
use kagiroi_compat_rt as host;
pub use log::{serial, storage_log};
use storage_core::completion::{CompletionReason, CompletionStatus};
use storage_core::request::StorageRequest;
pub use storage_core::resources;
use storage_core::runtime;
#[cfg(all(
    target_arch = "aarch64",
    target_os = "none",
    feature = "resident-images"
))]
pub mod resident;
pub use storage_core::runtime::{
    StorageAllocator, handle_alloc_error, handle_panic, init_heap_once,
};
pub use storage_core::swap;
mod channel;
pub mod evidence_store;
mod virtio_device;
pub mod xchan2;

#[cfg(feature = "verbose-log")]
pub(crate) const VERBOSE_LOG_ENABLED: bool = true;
#[cfg(not(feature = "verbose-log"))]
pub(crate) const VERBOSE_LOG_ENABLED: bool = false;

pub(crate) fn log_str(msg: &str) {
    log::line::log_str(msg);
}

// ストレージ I/O 時のログ・フォーマットでスタックを大きく消費するため、余裕を持って確保する
const RESUME_STACK_SIZE: usize = 256 * 1024;

struct ResumeStack(UnsafeCell<[u8; RESUME_STACK_SIZE]>);
unsafe impl Sync for ResumeStack {}

struct StorageSlot(UnsafeCell<Option<StorageOs>>);
unsafe impl Sync for StorageSlot {}

static RESUME_STACK: ResumeStack = ResumeStack(UnsafeCell::new([0; RESUME_STACK_SIZE]));
static STORAGE_INSTANCE: StorageSlot = StorageSlot(UnsafeCell::new(None));
static BOOTCHK_LOGGED: AtomicBool = AtomicBool::new(false);
static PGFAULT_UPCALL_ENABLED: AtomicBool = AtomicBool::new(false);

const STORAGE_BLOCK_BYTES: usize = 512;
/// Upper bound of channel requests served per main-loop iteration.
const REQUESTS_PER_POLL: usize = abi::storage_channel::STORAGE_CHANNEL_SLOT_COUNT_V1;

pub const fn xchan2_endpoint(
    trace_id: u128,
    doorbell_res_id: u32,
    lease_res_id: u32,
) -> libos_common::xchan2::XChan2EndpointV1 {
    libos_common::xchan2::storageos_endpoint(trace_id, doorbell_res_id, lease_res_id)
}

// Pre-maturity cutover: only the modern PCI virtio-blk identity is accepted.
const VIRTIO_BLK_DEVICE_IDS: [u16; 1] = [0x1042];

#[allow(dead_code)]
#[repr(align(16))]
struct PgfaultUpcallStack([u8; 8192]);

static mut PGFAULT_UPCALL_STACK: PgfaultUpcallStack = PgfaultUpcallStack([0; 8192]);

fn pgfault_return_or_abort() -> ! {
    if let Err(err) = host::sys_exo_pgfault_return() {
        serial_println!("[PF][storage] return failed err={:?}", err);
        let _ = host::exo_abort();
    }
    loop {
        core::hint::spin_loop();
    }
}

extern "C" fn storage_pgfault_handler(addr: u64, code: u64) {
    let code32 = code as u32;
    match storage_core::cache_bridge::handle_storage_fault(addr, code32) {
        storage_core::cache_bridge::StorageCacheFaultOutcome::Resolved => {
            pgfault_return_or_abort();
        }
        storage_core::cache_bridge::StorageCacheFaultOutcome::Unhandled(action) => {
            serial_println!(
                "[PF][storage] unhandled addr=0x{:x} code=0x{:x} action={:?}",
                addr,
                code32,
                action
            );
            let _ = host::exo_abort();
            loop {
                core::hint::spin_loop();
            }
        }
    }
}

fn install_pgfault_handler() {
    if PGFAULT_UPCALL_ENABLED.load(AtomicOrdering::Acquire) {
        return;
    }
    let base = core::ptr::addr_of!(PGFAULT_UPCALL_STACK) as usize;
    let stack_top = (base + core::mem::size_of::<PgfaultUpcallStack>()) as u64;
    let cfg = pgfault::ExoPgfaultConfigV1 {
        version: pgfault::PGFAULT_CONFIG_VERSION_V1,
        flags: pgfault::PGFAULT_FLAG_NONE,
        handler: storage_pgfault_handler as *const () as u64,
        stack_top,
        reserved: [0; 2],
    };
    match host::sys_exo_set_pgfault_v1(&cfg) {
        Ok(true) => {
            PGFAULT_UPCALL_ENABLED.store(true, AtomicOrdering::Release);
            serial_println!(
                "[STORAGEOS][BOOT] sys_exo_set_pgfault_v1 ok handler=0x{:x} stack=0x{:x}",
                cfg.handler,
                cfg.stack_top
            );
        }
        Ok(false) => {
            host::sys_exo_set_pgfault(storage_pgfault_handler as *const () as usize);
            PGFAULT_UPCALL_ENABLED.store(true, AtomicOrdering::Release);
            serial_println!("[STORAGEOS][BOOT] sys_exo_set_pgfault fallback ok");
        }
        Err(err) => {
            serial_println!(
                "[STORAGEOS][BOOT] sys_exo_set_pgfault_v1 err={:?} (fallback skip)",
                err
            );
        }
    }
}

/// StorageOS が把握する VirtIO ブロックデバイスのスナップショット。
#[derive(Debug, Default)]
pub struct VirtioSnapshot {
    pub devices: Vec<BootVirtioDevice>,
    pub configs: Vec<BootVirtioPciConfig>,
}

impl VirtioSnapshot {
    pub fn from_bootinfo(
        header: &BootVirtioHeader,
        devices: &[BootVirtioDevice],
        configs: &[BootVirtioPciConfig],
    ) -> Self {
        let dev_count = header.device_count as usize;
        let cfg_count = header.config_count as usize;
        Self {
            devices: devices.iter().cloned().take(dev_count).collect(),
            configs: configs.iter().cloned().take(cfg_count).collect(),
        }
    }
}

/// A request taken from the channel whose completion is not yet published.
/// A resume re-entry that finds it without a completion cannot know the device
/// effect, so it completes fail-closed instead of re-executing. The payload is
/// not kept: nothing executes from here.
#[derive(Debug)]
struct InflightRequest {
    request: StorageRequest,
    completion: Option<(CompletionStatus, Vec<u8>)>,
    stamp: Option<storage_core::receipt::Stamp>,
}

/// StorageOS サービス。virtio-blk runtime と storage.request_channel.v1 を所有する。
#[derive(Default)]
pub struct StorageOs {
    pub virtio: VirtioSnapshot,
    pub devices: Vec<resources::VirtioDeviceResources>,
    pub virtio_contexts: Vec<virtio_device::VirtioBlkDeviceCtx>,
    pub virtio_runtimes: Vec<virtio_device::VirtioRuntime>,
    channel: Option<channel::AttachedChannel>,
    workspace_device: storage_core::workspace_device::Provider,
    persistent_home: storage_core::persistent_home::Provider,
    /// The package store read window (`abi::storage::store_pages`).
    store_window: storage_core::store_window::Provider,
    /// The package store image's writer rules on the desktop disk.
    #[cfg(any(test, all(target_arch = "aarch64", target_os = "none")))]
    pkg_store: storage_core::pkg_store_writer::PkgStoreWriter,
    pub swap_store: swap::SwapStore,
    pub authority_journal: storage_core::journal::StorageJournal,
    pub last_write_quarantine_report: Option<StorageCorruptionReportV1>,
    pub last_commit_witness: Option<StorageCommitWitnessV1>,
    pub last_commit_receipt: Option<StorageCommitReceiptV1>,
    pub last_accepted_replay_receipt: Option<StorageReplayReceiptV1>,
    /// Committed named-file records restored from / persisted to KGAUTH01.
    pub(crate) file_table: Vec<storage_core::file_store::StorageFileRecordV1>,
    /// File table of the other readable plane, which the next snapshot write
    /// replaces. Its blocks stay untouched until then while space allows.
    pub(crate) fallback_file_table: Vec<storage_core::file_store::StorageFileRecordV1>,
    /// Committed KGAUTH01 plane/generation; quarantined after a fail-closed
    /// plane selection.
    pub(crate) snapshot_state: storage_core::authority_snapshot::SnapshotState,
    pub storage_pid: u32,
    pub main_loop_iter: u64,
    inflight: Option<InflightRequest>,
    reader: storage_core::live_reader::Reader,
    last_attach_outcome: Option<QueueAttachOutcome>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QueueAttachOutcome {
    Attached,
    NotMapped(channel::QueueAttachBlockReasonV1),
}

#[allow(unreachable_patterns)]
fn storage_opcode_name(opcode: StorageOpcode) -> &'static str {
    match opcode {
        StorageOpcode::Identify => "identify",
        StorageOpcode::Write => "write",
        StorageOpcode::Read => "read",
        StorageOpcode::Flush => "flush",
        _ => "unknown",
    }
}

impl StorageOs {
    pub fn new(virtio: VirtioSnapshot) -> Self {
        Self {
            virtio,
            devices: Vec::new(),
            virtio_contexts: Vec::new(),
            virtio_runtimes: Vec::new(),
            channel: None,
            workspace_device: Default::default(),
            persistent_home: Default::default(),
            store_window: Default::default(),
            #[cfg(any(test, all(target_arch = "aarch64", target_os = "none")))]
            pkg_store: Default::default(),
            swap_store: swap::SwapStore::new(),
            authority_journal: storage_core::journal::StorageJournal::new(),
            last_write_quarantine_report: None,
            last_commit_witness: None,
            last_commit_receipt: None,
            last_accepted_replay_receipt: None,
            file_table: Vec::new(),
            fallback_file_table: Vec::new(),
            snapshot_state: storage_core::authority_snapshot::SnapshotState {
                current: None,
                quarantined: false,
            },
            storage_pid: 0,
            main_loop_iter: 0,
            inflight: None,
            reader: Default::default(),
            last_attach_outcome: None,
        }
    }

    /// Evidence for the namespace and epoch written to this snapshot.
    pub(crate) fn snapshot_carry(
        &self,
        namespace_id: u32,
        epoch: u64,
    ) -> storage_core::file_store::SnapshotCarry {
        storage_core::file_store::SnapshotCarry {
            commit_witness: self
                .last_commit_witness
                .filter(|w| w.namespace_id == namespace_id),
            commit_receipt: self
                .last_commit_receipt
                .filter(|r| r.namespace_id == namespace_id),
            quarantine_report: self
                .last_write_quarantine_report
                .filter(|r| r.namespace_id == namespace_id && r.journal_epoch == epoch),
            replay_receipt: self
                .last_accepted_replay_receipt
                .filter(|r| r.namespace_id == namespace_id && r.journal_epoch == epoch),
        }
    }

    /// Compaction retires references to the discarded records after the
    /// snapshot flush. The independent quarantine report survives.
    pub(crate) fn forget_compacted_evidence(&mut self, namespace_id: u32, epoch: u64) {
        self.last_commit_witness = self
            .last_commit_witness
            .filter(|w| w.namespace_id != namespace_id);
        self.last_commit_receipt = self
            .last_commit_receipt
            .filter(|r| r.namespace_id != namespace_id);
        self.last_accepted_replay_receipt = self
            .last_accepted_replay_receipt
            .filter(|r| r.namespace_id != namespace_id || r.journal_epoch != epoch);
    }

    fn refresh_storage_pid(&mut self, context: &str) {
        match refresh_storage_pid_cache() {
            Ok(pid) if pid != 0 => {
                self.storage_pid = pid;
                let mut msg: String<96> = String::new();
                let _ = write!(
                    msg,
                    "[STORAGEOS] storage pid refresh context={} pid=0x{:x}",
                    context, pid
                );
                log_str(msg.as_str());
            }
            Ok(_) => {
                self.storage_pid = storage_pid_cached();
                let mut msg: String<112> = String::new();
                let _ = write!(
                    msg,
                    "[STORAGEOS] storage pid refresh context={} zero cached=0x{:x}",
                    context, self.storage_pid
                );
                log_str(msg.as_str());
            }
            Err(err) => {
                self.storage_pid = storage_pid_cached();
                let mut msg: String<144> = String::new();
                let _ = write!(
                    msg,
                    "[STORAGEOS] storage pid refresh context={} err={:?} cached=0x{:x}",
                    context, err, self.storage_pid
                );
                log_str(msg.as_str());
            }
        }
    }

    /// BootInfo から StorageOS を初期化する。
    pub fn initialise_from_bootinfo(
        header: &BootVirtioHeader,
        devices: &[BootVirtioDevice],
        configs: &[BootVirtioPciConfig],
        _caps: &[libos_common::cap::Capability],
    ) -> Result<Self> {
        let mut boot_msg: String<128> = String::new();
        let _ = write!(
            boot_msg,
            "[STORAGEOS] bootinfo slice lens devices={} configs={}",
            devices.len(),
            configs.len()
        );
        log_str(boot_msg.as_str());
        let snapshot = VirtioSnapshot::from_bootinfo(header, devices, configs);
        let mut storage = Self::new(snapshot);
        storage.collect_resources()?;
        // Device identity and config-layout authority must be projected by
        // BootInfo. Implicit MMIO scanning maps config pages before the DMA
        // admission gate and therefore cannot participate in exact rollback.
        if storage.virtio_contexts.is_empty() {
            serial_println!(
                "[STORAGEOS][BLOCKED] blocking_reason=boot_projected_virtio_device_required acceptance_eligible=false"
            );
        }
        log_str("[STORAGEOS][TRACE] collect_resources complete");
        storage.refresh_storage_pid("boot");
        let mut msg: String<96> = String::new();
        let _ = write!(
            msg,
            "[STORAGEOS] resources devices={} contexts={}",
            storage.devices.len(),
            storage.virtio_contexts.len()
        );
        log_str(msg.as_str());
        let outcome = storage.attach_request_channel();
        storage.record_attach_outcome(outcome);
        Ok(storage)
    }

    fn handle_lease_notice(&mut self, notice: LeaseNotice) {
        let lease_id = notice.lease_id();
        let res_id = notice.res_id();
        let provider_pid = notice.provider_pid();
        let deadline_tick = notice.deadline_tick();
        serial_println!(
            "[STORAGEOS][LEASE] notice lease_id=0x{:08x} res=0x{:08x} provider={} deadline_tick={}",
            lease_id.0,
            res_id,
            provider_pid,
            deadline_tick
        );
        log_str("[STORAGEOS][LEASE] teardown begin");

        let notice_inner = notice.into_inner();
        let revocation = match notice.bind(Lease::new((), lease_id)) {
            Ok(r) => r,
            Err(err) => {
                serial_println!(
                    "[STORAGEOS][LEASE][WARN] notice bind failed lease_id=0x{:08x} err={:?}",
                    lease_id.0,
                    err
                );
                return;
            }
        };

        if let Err(err) = self.teardown_for_lease_notice(&notice_inner) {
            serial_println!("[STORAGEOS][LEASE][WARN] teardown err={:?}", err);
            return;
        }

        match revocation.ack() {
            Ok(_revoked) => {
                serial_println!("[STORAGEOS][LEASE] ack ok lease_id=0x{:08x}", lease_id.0);
                // After teardown we must not continue touching unmapped resources. Exit and let
                // the orchestrator decide the recovery strategy.
                host::sys_exit(0);
            }
            Err(err) => {
                serial_println!(
                    "[STORAGEOS][LEASE][WARN] ack failed lease_id=0x{:08x} err={:?}",
                    lease_id.0,
                    err
                );
                host::sys_exit(1);
            }
        }
    }

    fn teardown_for_lease_notice(&mut self, _notice: &abi::lease::LeaseNoticeV1) -> Result<()> {
        // This thread still owns the channel until it acknowledges revocation.
        // Publish the exact buffered result while its attachment is valid. For
        // an interrupted dispatch with no result, leave the slot PROCESSING so
        // the next attachment can report the unknown effect without replay.
        self.publish_inflight_completion(false);
        self.inflight = None;
        if let Some(channel) = self.channel.take() {
            channel.detach();
            channel::STOP_ANSWER.detached();
        }

        self.workspace_device.close_region();
        self.persistent_home.close();
        self.store_window.close();

        // 2) Tear down virtio DMA + VRing mappings.
        for runtime in self.virtio_runtimes.iter_mut() {
            runtime.teardown()?;
        }
        Ok(())
    }

    /// Serve up to `REQUESTS_PER_POLL` channel requests in sequence order.
    pub fn poll(&mut self) -> Result<bool> {
        #[cfg(all(
            target_arch = "aarch64",
            target_os = "none",
            feature = "resident-images"
        ))]
        let started_on = self.reader.next_image();
        let home_work = self
            .virtio_runtimes
            .first_mut()
            .is_some_and(|io| self.persistent_home.poll(io));
        let home_work = home_work
            | self
                .virtio_runtimes
                .first_mut()
                .is_some_and(|io| self.store_window.poll(io));
        if self.channel.is_none() {
            return Ok(home_work);
        }
        let mut processed = self.finish_interrupted_request() + usize::from(home_work);
        if cfg!(feature = "self-host-workspace-mount")
            && let Some(io) = self.virtio_runtimes.first_mut()
            && self.workspace_device.poll(io)
        {
            processed += 1;
        }

        while processed < REQUESTS_PER_POLL {
            let Some(channel) = self.channel.as_mut() else {
                break;
            };
            match channel.take_next() {
                channel::TakeOutcome::Idle => break,
                channel::TakeOutcome::Request(request) => {
                    channel::STOP_ANSWER.serving(request.slot);
                    #[cfg(all(
                        target_arch = "aarch64",
                        target_os = "none",
                        feature = "resident-images"
                    ))]
                    self.reader.admissions.record(request.seq_no);
                    self.inflight = Some(InflightRequest {
                        request: request.without_payload(),
                        completion: None,
                        stamp: None,
                    });
                    let (status, data) = self.handle_request(&request);
                    if let Some(inflight) = self.inflight.as_mut() {
                        inflight.completion = Some((status, data));
                    }
                    self.publish_inflight_completion(true);
                    processed += 1;
                    #[cfg(all(
                        target_arch = "aarch64",
                        target_os = "none",
                        feature = "resident-images"
                    ))]
                    if started_on != self.reader.next_image() {
                        // Never dequeue a successor on the outgoing stack.
                        break;
                    }
                }
                channel::TakeOutcome::Rejected { seq, status } => {
                    log_channel_event("rejected", seq, None, status);
                    processed += 1;
                }
                channel::TakeOutcome::Quarantined { seq } => {
                    serial_println!(
                        "[STORAGEOS][CHANNEL] event=quarantined seq={} reason={} acceptance_eligible=false",
                        seq,
                        CompletionReason::ChannelSequenceViolation.label()
                    );
                    processed += 1;
                    break;
                }
            }
        }
        Ok(processed > 0)
    }

    /// A resume re-entry may find a request taken by the interrupted stack.
    fn finish_interrupted_request(&mut self) -> usize {
        if self.inflight.is_none() {
            return 0;
        }
        self.publish_inflight_completion(true);
        1
    }

    fn publish_inflight_completion(&mut self, allow_read: bool) {
        let Some(inflight) = self.inflight.as_ref() else {
            return;
        };
        let request = &inflight.request;
        let mut answer = inflight
            .completion
            .as_ref()
            .map(|(s, d)| (*s, d.as_slice()));
        let mut rebuilt = None;
        if let Some(stamp) = inflight.stamp {
            let peer = self
                .channel
                .as_ref()
                .and_then(|channel| channel.bound_peer(request));
            if !answer.is_some_and(|(status, bytes)| {
                status == CompletionStatus::Ok
                    && peer.is_some_and(|id| stamp.matches(id, request, self.snapshot_state, bytes))
            }) {
                answer = None;
                if allow_read
                    && let Some(peer) = peer
                    && let Some(io) = self.virtio_runtimes.first_mut()
                {
                    rebuilt = stamp.rebuild(peer, request, self.snapshot_state, io);
                }
            }
        }
        if inflight.stamp.is_none()
            && matches!(
                request.file,
                Some(
                    storage_core::request::FileOp::Save | storage_core::request::FileOp::OwnerSave
                )
            )
            && matches!(answer, Some((CompletionStatus::Ok, _)))
        {
            answer = None;
        }
        let (status, data) = if let Some(bytes) = rebuilt.as_ref() {
            (CompletionStatus::Ok, bytes.as_slice())
        } else if let Some(known) = answer {
            known
        } else if allow_read {
            (
                CompletionStatus::typed(
                    Error::IOError,
                    CompletionReason::RecoveryMissingPrecondition,
                ),
                &[] as &[u8],
            )
        } else {
            // Revocation: never issue fresh I/O. Leave the slot PROCESSING
            // so the next attachment reports the uncertain effect.
            return;
        };
        // Keep the witness until publication. The channel verifies the
        // descriptor again and refuses a second transition to COMPLETED.
        let published = self.channel.as_ref().is_some_and(|channel| {
            if channel.complete(request, status, data) {
                return true;
            }
            channel.quarantine_interrupted(request);
            false
        });
        channel::STOP_ANSWER.served();
        if published && !quiet_raw_read(request, status) {
            log_channel_event("completed", request.seq_no, Some(request.opcode), status);
        }
        self.inflight = None;
    }

    fn handle_request(&mut self, request: &StorageRequest) -> (CompletionStatus, Vec<u8>) {
        match self.dispatch_request(request) {
            Ok(data) => (CompletionStatus::Ok, data),
            Err(status) => (status, Vec::new()),
        }
    }

    fn drive_lease_poller(&mut self, poller: &mut LeasePoller) -> WaitSet {
        for _ in 0..4 {
            match poller.step(&mut (), &mut ()) {
                TaskPoll::Ready(Ok(notice)) => {
                    self.handle_lease_notice(notice);
                    continue;
                }
                TaskPoll::Ready(Err(err)) => {
                    if crate::VERBOSE_LOG_ENABLED {
                        serial_println!("[STORAGEOS][LEASE] poll err={:?}", err);
                    }
                    return WaitSet::NONE;
                }
                TaskPoll::Pending(ws) => return ws,
            }
        }
        WaitSet::LEASE | WaitSet::TIMER0
    }

    fn log_cap_snapshot(&self) {
        const SNAPSHOT_LIMIT: usize = 32;
        let mut snapshot = [CapabilityInfoV1::default(); SNAPSHOT_LIMIT];
        match host::exo_cap_query(0, &mut snapshot) {
            Ok(total) => {
                let count = core::cmp::min(total, snapshot.len());
                let mut warn_count = 0usize;
                for info in snapshot.iter().take(count) {
                    let res = ResId(info.res_id);
                    let rights = Rights::from_bits_truncate(info.rights);
                    if VERBOSE_LOG_ENABLED {
                        let mut msg: String<176> = String::new();
                        let _ = write!(
                            msg,
                            "[STORAGEOS] cap snapshot res=0x{:08x} ty=0x{:x} rights=0x{:x} domain={:?} ns=0x{:x}",
                            info.res_id,
                            res.ty(),
                            rights.bits(),
                            info.domain,
                            info.namespace.raw()
                        );
                        log_str(msg.as_str());
                    }

                    if res.ty() == 0x02 && !rights.contains(Rights::W | Rights::M) {
                        warn_count += 1;
                        let mut warn: String<160> = String::new();
                        let _ = write!(
                            warn,
                            "[STORAGEOS] cap warning res=0x{:08x} lacks W|M (rights=0x{:x})",
                            info.res_id,
                            rights.bits()
                        );
                        log_str(warn.as_str());
                    }
                }
                let mut summary: String<160> = String::new();
                let _ = write!(
                    summary,
                    "[STORAGEOS] cap summary total={} logged={} warnings={}{}",
                    total,
                    count,
                    warn_count,
                    if total > snapshot.len() {
                        " (truncated)"
                    } else {
                        ""
                    }
                );
                log_str(summary.as_str());
            }
            Err(err) => {
                let mut msg: String<144> = String::new();
                let _ = write!(msg, "[STORAGEOS] exo_cap_query failed err={:?}", err);
                log_str(msg.as_str());
            }
        }
    }

    fn process_request(
        runtime: &mut virtio_device::VirtioRuntime,
        request: &StorageRequest,
    ) -> Result<Vec<u8>> {
        match request.opcode {
            StorageOpcode::Identify => Self::handle_identify(runtime, request),
            StorageOpcode::Read => Self::handle_read(runtime, request),
            StorageOpcode::Write => Self::handle_write(runtime, request).map(|()| Vec::new()),
            StorageOpcode::Flush => Self::handle_flush(runtime).map(|()| Vec::new()),
        }
    }

    fn handle_identify(
        runtime: &mut virtio_device::VirtioRuntime,
        request: &StorageRequest,
    ) -> Result<Vec<u8>> {
        match runtime.identify_outcome()? {
            virtio_device::IdentifyOutcome::Completed { data } => {
                let mut msg: String<128> = String::new();
                let _ = write!(msg, "[STORAGEOS] IDENTIFY len={} bytes", data.len());
                log_str(msg.as_str());
                Ok(data)
            }
            virtio_device::IdentifyOutcome::Unsupported => {
                serial_println!(
                    "[STORAGEOS][WARN] identify unsupported seq={}",
                    request.seq_no
                );
                // Backend dispatch maps NotFound to a typed non-success
                // completion. Unsupported GET_ID must never look successful.
                Err(Error::NotFound)
            }
        }
    }

    fn handle_read(
        runtime: &mut virtio_device::VirtioRuntime,
        request: &StorageRequest,
    ) -> Result<Vec<u8>> {
        let expected_bytes = (request.block_count as usize).saturating_mul(STORAGE_BLOCK_BYTES);
        if expected_bytes == 0 {
            return Err(Error::InvalidArgument);
        }
        let mut read_buf = runtime.read_blocks_dma_bounce(request.lba, request.block_count)?;
        if read_buf.len() < expected_bytes {
            return Err(Error::IOError);
        }
        read_buf.truncate(expected_bytes);
        Ok(read_buf)
    }

    fn handle_write(
        runtime: &mut virtio_device::VirtioRuntime,
        request: &StorageRequest,
    ) -> Result<()> {
        let expected_bytes = (request.block_count as usize).saturating_mul(STORAGE_BLOCK_BYTES);
        if expected_bytes == 0 || request.payload.len() != expected_bytes {
            return Err(Error::InvalidArgument);
        }
        runtime.write_blocks_dma_bounce(request.lba, request.block_count, &request.payload)
    }

    fn handle_flush(runtime: &mut virtio_device::VirtioRuntime) -> Result<()> {
        let result = runtime.flush_device();
        if let Err(err) = &result {
            let mut msg: String<96> = String::new();
            let _ = write!(msg, "[STORAGEOS] flush err={:?}", err);
            log_str(msg.as_str());
        }
        result
    }

    fn idle_waitset(&self, lease_wait: WaitSet) -> WaitSet {
        let mut wait = lease_wait;
        if self.channel.is_some() {
            wait |= WaitSet::IPC_STOR;
        }
        // No client doorbell is projected yet (S1-client adds the EventTx), so
        // the attached channel is observed on the registered wait's timer.
        wait | WaitSet::TIMER0
    }
}

/// Successful raw Reads since boot; one line for every 4096 of them.
static QUIET_RAW_READS: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);

fn quiet_raw_read(request: &StorageRequest, status: CompletionStatus) -> bool {
    if request.opcode != StorageOpcode::Read || request.file.is_some() || status.as_flag() != 0 {
        return false;
    }
    let n = QUIET_RAW_READS.fetch_add(1, core::sync::atomic::Ordering::Relaxed) + 1;
    if n % 4096 == 0 {
        serial_println!(
            "[STORAGEOS][CHANNEL] raw_reads_completed={} last_seq={} (successful raw reads are counted, not logged one by one) acceptance_eligible=false",
            n,
            request.seq_no
        );
    }
    true
}

fn log_channel_event(
    event: &str,
    seq: u64,
    opcode: Option<StorageOpcode>,
    status: CompletionStatus,
) {
    serial_println!(
        "[STORAGEOS][CHANNEL] event={} seq={} opcode={} error_flag={} reason={} reason_code={} acceptance_eligible=false",
        event,
        seq,
        opcode.map(storage_opcode_name).unwrap_or("none"),
        status.as_flag(),
        status.reason_label(),
        status.reason_code()
    );
}

fn log_runtime_failure(device_id: u16, err: Error) {
    let mut msg: String<128> = String::new();
    let _ = write!(
        msg,
        "[STORAGEOS] virtio runtime init failed did=0x{:04x} err={:?}",
        device_id, err
    );
    log_str(msg.as_str());
}

/// StorageOS のエントリポイント。
pub fn entry_main() -> ! {
    log_str("[STORAGEOS] entry_main begin");
    install_pgfault_handler();
    runtime::init_heap_once();
    pager::init_tracker();
    log_str("[STORAGEOS] heap init done");
    // シリアル経路を明示する前にダイレクトに吐き出し、起動可否を追跡する
    const MARKER: &[u8] = b"[STORAGEOS] entry_main reached\n";
    let _ = kagiroi_rt::io::write(libos_common::STDOUT_FD as usize, MARKER);
    let _ = kagiroi_rt::io::write(libos_common::STDERR_FD as usize, MARKER);
    crate::serial::set_log_route(0);
    log_str("[STORAGEOS] stdout routed to serial (early boot)");
    // StorageOS はストレージ提供側のため、BootInfo の mount/rootfs 適用は行わない。

    unsafe {
        if let Some(existing) = (*STORAGE_INSTANCE.0.get()).as_mut() {
            log_str("[STORAGEOS] reusing existing instance");
            let stack_base = (*RESUME_STACK.0.get()).as_ptr();
            let stack_top = stack_base.add(RESUME_STACK_SIZE) as usize;
            let aligned = stack_top & !0xFusize;
            if let Err(err) = exo_set_resume_with_context(
                storage_resume_trampoline as *const () as usize,
                aligned,
                ResumeContext::StorageOs,
            ) {
                let mut msg: heapless::String<112> = heapless::String::new();
                let _ = core::fmt::write(
                    &mut msg,
                    format_args!("[STORAGEOS] resume trampoline reuse err={:?}", err),
                );
                log_str(msg.as_str());
            }
            storage_main_loop(existing);
        }
    }
    log_str("[STORAGEOS] bootinfo init begin");
    unsafe {
        match initialise_from_bootinfo_uva() {
            Ok(storage) => {
                log_str("[STORAGEOS] bootinfo init ok");
                *STORAGE_INSTANCE.0.get() = Some(storage);
                if BOOTCHK_LOGGED
                    .compare_exchange(false, true, AtomicOrdering::AcqRel, AtomicOrdering::Acquire)
                    .is_ok()
                {
                    serial_println!(
                        "{}",
                        BootchkOk {
                            phase: "libos-early",
                            mask: abi::bootchk::BOOTCHK_MASK_RING
                                | abi::bootchk::BOOTCHK_MASK_LIBOS
                        }
                    );
                }
            }
            Err(err) => {
                let mut msg: heapless::String<96> = heapless::String::new();
                let _ = core::fmt::write(
                    &mut msg,
                    format_args!("[STORAGEOS] bootinfo init err={:?}", err),
                );
                serial_println!("[STORAGEOS][ERROR] bootinfo init err={:?}", err);
                log_str(msg.as_str());
                *STORAGE_INSTANCE.0.get() = Some(StorageOs::default());
            }
        }

        let stack_base = (*RESUME_STACK.0.get()).as_ptr();
        let stack_top = stack_base.add(RESUME_STACK_SIZE) as usize;
        let aligned = stack_top & !0xFusize;
        let resume_res = exo_set_resume_with_context(
            storage_resume_trampoline as *const () as usize,
            aligned,
            ResumeContext::StorageOs,
        );
        let msg = format!(
            "[STORAGEOS][TRACE] resume trampoline set res={:?} entry=0x{:x} stack=0x{:x}",
            resume_res, storage_resume_trampoline as *const () as usize, aligned
        );
        log_str(msg.as_str());

        match (*STORAGE_INSTANCE.0.get()).as_mut() {
            Some(storage) => storage_main_loop(storage),
            None => storage_safe_wait_loop("storage_main_loop entry: instance not initialised"),
        }
    }
}

unsafe fn initialise_from_bootinfo_uva() -> Result<StorageOs> {
    unsafe {
        let bootinfo_ptr =
            BootInfo::from_ptr(bootinfo_base() as *const u8).ok_or(Error::NotFound)?;
        let header = bootinfo_ptr.virtio_header();
        let devices = bootinfo_ptr.virtio_devices();
        let configs = bootinfo_ptr.virtio_pci_configs();
        let caps = bootinfo_ptr.cap_array();
        StorageOs::initialise_from_bootinfo(header, devices, configs, caps)
    }
}

fn storage_safe_wait_loop(reason: &str) -> ! {
    serial_println!("[STORAGEOS][ERROR] {} ; entering safe wait loop", reason);
    loop {
        // Registered wait only; no peer PID hint or non-blocking compensation.
        wait_for(WaitSet::TIMER0);
    }
}

fn storage_main_loop(storage: &mut StorageOs) -> ! {
    serial_println!("[STORAGEOS][TRACE] storage_main_loop entry (serial)");
    let mut lease_poller = LeasePoller::new();
    #[cfg(all(
        target_arch = "aarch64",
        target_os = "none",
        feature = "resident-images"
    ))]
    resident::dispatch(storage, &mut lease_poller);
    #[cfg(not(all(
        target_arch = "aarch64",
        target_os = "none",
        feature = "resident-images"
    )))]
    loop {
        storage_iteration(storage, &mut lease_poller);
    }
}

fn storage_iteration(storage: &mut StorageOs, lease_poller: &mut LeasePoller) {
    storage_core::cache_bridge::drive_reclaim_tick();
    let lease_wait = storage.drive_lease_poller(lease_poller);
    let has_work = storage.poll().unwrap_or(false);
    if !has_work {
        // The existing kagiroi_rt registered-wait contract owns idle
        // blocking (#164); StorageOS adds no non-blocking or handoff compensation.
        wait_for(storage.idle_waitset(lease_wait));
    }
    storage.main_loop_iter = storage.main_loop_iter.wrapping_add(1);
}

extern "C" fn storage_resume_trampoline() -> ! {
    unsafe {
        match (*STORAGE_INSTANCE.0.get()).as_mut() {
            Some(storage) => storage_main_loop(storage),
            None => storage_safe_wait_loop("resume_trampoline: instance not initialised"),
        }
    }
}
