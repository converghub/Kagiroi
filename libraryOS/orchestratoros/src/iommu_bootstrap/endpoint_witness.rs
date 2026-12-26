//! Input activation through the receiver's own queue leases, and its
//! observation record.
//!
//! The steps decide whether Display may receive the input bindings; their
//! status is kept here. The witness written to the mailbox afterwards is an
//! observation for a reader that has an export: a witness that cannot be
//! built or written never changes that status.
use super::{
    ENDPOINT_CONTROLLER, ENDPOINT_RECEIVER, NextWake,
    endpoint_class::{GRAPHICS, NETWORK, STORAGE},
    endpoint_controller::{
        NETWORK_DEVICE_STEP, NETWORK_LEASE_STEP, NETWORK_POSITIVE_STEP, NETWORK_QUEUE_STEP,
        NETWORK_RAM_STEP, NETWORK_RECEIVER_SLOT, PENDING, Peripheral, STORAGE_DEVICE_STEP,
        STORAGE_LEASE_STEP, STORAGE_POSITIVE_STEP, STORAGE_QUEUE_STEP, STORAGE_RAM_STEP,
        STORAGE_RECEIVER_SLOT,
    },
    endpoint_device, endpoint_queue, endpoint_receiver_queue as rq,
};
use alloc::sync::Arc;
use libos_common::{Error, Result, cap::Perm, input_bootstrap_export as w};
use spin::Mutex;
#[derive(Clone, Copy, PartialEq, Eq)]
enum Phase {
    Fresh,
    Mapping,
    Waiting,
    Running,
    Published,
    Failed,
}
struct State {
    phase: Phase,
    caps: Option<[abi::capability::CapToken; 4]>,
    maps: [Option<bool>; 4],
    result: Option<w::Witness>,
    owner: Option<Arc<rq::Owner>>,
    step: u8,
    /// Status of the finished steps (0: activation completed).
    outcome: Option<i64>,
    /// The witness reached the mailbox for an observer.
    observed: bool,
}
static NORMAL: super::ordinary_dma::Owner = super::ordinary_dma::Owner::new();
static REJECTIONS: super::endpoint_rejections::Owner = super::endpoint_rejections::Owner::new();
static STATE: Mutex<State> = Mutex::new(State {
    phase: Phase::Fresh,
    caps: None,
    maps: [None; 4],
    result: None,
    owner: None,
    step: 0,
    outcome: None,
    observed: false,
});
pub(super) fn publish_create_diagnostic(mut record: libos_common::input_create_diagnostic::Record) {
    let s = STATE.lock();
    // Only the successful private normal operation enables the Display
    // attempt. Preserve page0 stage8 and page2 RPC/audit bytes unchanged.
    let Some(witness) = s.result.filter(|w| w.stage == 8 && w.status == 0) else {
        return;
    };
    if s.phase != Phase::Published
        || !s.observed
        || s.maps[2] != Some(true)
        || !NORMAL.finished()
        || ENDPOINT_CONTROLLER.activation_commit_receipt().is_none()
    {
        return;
    }
    record.export_generation = witness.export_generation;
    record.export_identity = witness.export_identity;
    let _ =
        unsafe { libos_common::input_create_diagnostic::publish_once(w::RECEIVER_IO_BASE, record) };
}
pub(super) fn cohort_readiness() -> super::EndpointActivationReadiness {
    let s = STATE.lock();
    // Private operation owner, not DTO/publication or transport ACK as authority.
    super::activation_readiness(
        s.phase == Phase::Failed,
        s.outcome,
        NORMAL.finished(),
        ENDPOINT_CONTROLLER.activation_commit_receipt().is_some(),
    )
}
pub(super) fn publish_parent_final(
    #[cfg(not(feature = "mac-graphics-interaction12"))]
    receipt: libos_common::input_parent_final::Receipt,
    #[cfg(feature = "mac-graphics-interaction12")]
    receipt: libos_common::mac_graphics_interaction_final::Receipt,
) -> core::result::Result<(), ()> {
    let state = STATE.lock();
    let witness = state.result.ok_or(())?;
    if state.phase != Phase::Published
        || !state.observed
        || state.maps[2] != Some(true)
        || witness.stage != 8
        || witness.status != 0
        || receipt.parent.scope.export_generation != witness.export_generation
        || receipt.parent.scope.export_identity != witness.export_identity
    {
        return Err(());
    }
    // Existing Root-writer receiver page; neither target mapping is writable.
    #[cfg(not(feature = "mac-graphics-interaction12"))]
    {
        unsafe { libos_common::input_parent_final::publish_once(w::RECEIVER_IO_BASE, receipt) }
    }
    #[cfg(feature = "mac-graphics-interaction12")]
    {
        unsafe {
            libos_common::mac_graphics_interaction_final::publish_once(w::RECEIVER_IO_BASE, receipt)
        }
    }
}
pub(super) fn receiver_retirement_resolved(pid: u32) -> bool {
    if pid != w::TARGET_PID {
        return true;
    }
    STATE
        .lock()
        .owner
        .as_ref()
        .is_none_or(|o| o.snapshot().resolved)
}
/// Ends the steps with `witness.status`, then writes the witness for an
/// observer. Only the former is the activation's result.
fn publish(mut witness: w::Witness) -> Result<()> {
    // No device starts after this, and the machine stops: say which step it was.
    #[cfg(all(target_arch = "aarch64", target_os = "none"))]
    if witness.status != 0 {
        crate::serial::serial_println!(
            "[ORCH][IOMMU] activation refused status={} owner={} step={:#x} step_status={:?} calls={} queues={}/{} leases={}/{} role=diagnostic_fallback acceptance_eligible=false",
            witness.status,
            witness.preparation_owner,
            witness.preparation_step,
            witness.preparation_status,
            witness.preparation_calls,
            witness.queue_ready,
            witness.queue_calls,
            witness.receiver_leases,
            witness.receiver_terminals
        );
    }
    {
        let mut s = STATE.lock();
        s.outcome = Some(witness.status);
        s.phase = Phase::Published;
    }
    let audit = ENDPOINT_CONTROLLER.denied_audit();
    let evidence = ENDPOINT_CONTROLLER.activation_evidence();
    if let Some(audit) = audit.as_ref() {
        witness.negative_audit_digest = w::denied_audit_digest(audit);
    }
    if let Some(evidence) = evidence.as_ref() {
        // The record names two inputs and one display binding. A cohort of
        // another shape has no witness; its activation result stands.
        let Ok(members) = ENDPOINT_CONTROLLER.export_cohort_members() else {
            return Ok(());
        };
        witness.cohort_members = members;
        witness.activation_evidence_digest = w::activation_evidence_digest(evidence);
        if witness.stage == 5 {
            witness.stage = 6;
        }
    }
    let committed = ENDPOINT_CONTROLLER.activation_commit_receipt();
    if let Some(receipt) = committed.as_ref() {
        witness.activation_commit_digest = w::activation_commit_digest(receipt);
        if witness.stage == 6 {
            witness.stage = 7;
        }
    }
    let normal = NORMAL.audit();
    if let Some(normal) = normal.as_ref() {
        witness.normal_dma_digest = w::normal_dma_digest(normal);
        if witness.stage == 7 && witness.status == 0 && normal.complete() {
            witness.stage = 8;
        }
    }
    STATE.lock().result = Some(witness);
    let written = unsafe {
        w::publish_mailbox_witness(
            w::MAILBOX_BASE,
            witness,
            audit.as_ref(),
            evidence.as_ref(),
            REJECTIONS.audit().as_ref(),
            committed.as_ref(),
            normal.as_ref().map(|n| (w::RECEIVER_IO_BASE, n)),
        )
    };
    #[cfg(all(
        target_arch = "aarch64",
        target_os = "none",
        not(feature = "input-bootstrap-export")
    ))]
    if written
        && witness.stage == 8
        && witness.status == 0
        && let Some(gpu) = ENDPOINT_CONTROLLER.completed_graphics_probe()
        && gpu.endpoint == witness.cohort_members[2].endpoint
        && gpu.nonce == witness.nonce
        && gpu.backend_incarnation == witness.backend
    {
        let record = abi::klog2::KlogRootGraphicsDisplayInfoV1 {
            generation: witness.export_generation,
            identity: witness.export_identity,
            nonce: gpu.nonce,
            backend_incarnation: gpu.backend_incarnation,
            endpoint: gpu.endpoint,
            endpoint_resource: gpu.endpoint_resource,
            endpoint_generation: gpu.endpoint_generation,
            mapping_generation: gpu.mapping_generation,
            address_incarnation: gpu.address_incarnation,
            enabled_scanouts: gpu.enabled_scanouts,
            response_digest: gpu.raw_digest,
            activation_commit_digest: witness.activation_commit_digest,
        };
        // The existing input-evidence grant makes Root the unique writer of this page.
        unsafe { libos_common::root_graphics_observation::publish(w::RECEIVER_IO_BASE, record) };
    }
    STATE.lock().observed = written;
    Ok(())
}
fn run(
    generation: u64,
    identity: abi::proof::Digest256,
    proc: Arc<ioos::proc::ProcCap>,
) -> Result<NextWake> {
    let mut witness = ENDPOINT_CONTROLLER.device_witness(generation, identity);
    witness.preparation_owner = 11;
    witness.preparation_status = None;
    witness.receiver_pid = proc.pid();
    let owner = match rq::Owner::new(proc, generation, identity) {
        Ok(o) => Arc::new(o),
        Err(e) => {
            witness.status = e as i64;
            return publish(witness).map(|()| NextWake::NOW);
        }
    };
    {
        let mut s = STATE.lock();
        s.owner = Some(owner);
        s.result = Some(witness);
    }
    poll_run()
}
/// Runs the steps until one returns PENDING or the activation ends. Every
/// PENDING today reads memory without a doorbell (a receiver reply page, a
/// Kernel deferral while the receiver holds its own access, or a device used
/// ring read through the lease), so the steps run again on the next tick. An
/// ended activation changes Display readiness, which the native bootstrap
/// reads now.
fn poll_run() -> Result<NextWake> {
    const REJECTION_AFTER_STEP: u8 = 20;
    const EVIDENCE_STEP: u8 = 21;
    const NORMAL_STEP: u8 = 23;
    let (owner, mut witness) = {
        let s = STATE.lock();
        (
            s.owner.clone().ok_or(Error::IOError)?,
            s.result.ok_or(Error::IOError)?,
        )
    };
    let result = loop {
        let step = STATE.lock().step;
        let (kind, peripheral_class, peripheral_slot) =
            if (NETWORK_QUEUE_STEP..=NETWORK_RAM_STEP).contains(&step) {
                (Peripheral::Network, NETWORK, NETWORK_RECEIVER_SLOT)
            } else {
                (Peripheral::Block, STORAGE, STORAGE_RECEIVER_SLOT)
            };
        let result = match step {
            0 => {
                let (scope, mapping, pages) = match ENDPOINT_CONTROLLER.rejection_material(false) {
                    Ok(v) => v,
                    Err(_) => break Err(-abi::errno::EIO),
                };
                REJECTIONS.before(scope, mapping, pages, &mut super::endpoint_ram::Native)
            }
            1 => owner.discover().map(|_| ()),
            2 => {
                let receiver = match owner.receiver() {
                    Ok(receiver) => receiver,
                    Err(error) => break Err(error),
                };
                let pid = match kagiroi_rt::process::getpid() {
                    Ok(pid) => pid,
                    Err(_) => break Err(-abi::errno::EIO),
                };
                ENDPOINT_CONTROLLER
                    .reserve_device_guards_with(pid, receiver, &mut endpoint_device::Native)
                    .map_err(|_| -abi::errno::EIO)
            }
            3 => {
                let views = match owner.discover() {
                    Ok(views) => views,
                    Err(error) => break Err(error),
                };
                let guard = match ENDPOINT_CONTROLLER.denied_guard_iova(1) {
                    Ok(guard) => guard,
                    Err(_) => break Err(-abi::errno::EIO),
                };
                ENDPOINT_CONTROLLER
                    .prepare_receiver_queues_with(
                        views,
                        [
                            endpoint_queue::StatusTarget::Own,
                            endpoint_queue::StatusTarget::Guard(guard),
                        ],
                        &mut rq::Proxy(&owner),
                    )
                    .map(|_| ())
                    .map_err(|error| match error {
                        super::endpoint_controller::Error::Queue(
                            endpoint_queue::Error::Pending,
                        ) => PENDING,
                        _ => -abi::errno::EIO,
                    })
            }
            4 if ENDPOINT_CONTROLLER.holds(&GRAPHICS) => ENDPOINT_CONTROLLER
                .prepare_graphics_receiver_queue_with(
                    owner.ensure(2),
                    &mut rq::GraphicsProxy(&owner),
                ),
            5 if ENDPOINT_CONTROLLER.holds(&GRAPHICS) => {
                let receiver = match owner.receiver() {
                    Ok(receiver) => receiver,
                    Err(error) => break Err(error),
                };
                let pid = match kagiroi_rt::process::getpid() {
                    Ok(pid) => pid,
                    Err(_) => break Err(-abi::errno::EIO),
                };
                ENDPOINT_CONTROLLER
                    .prepare_graphics_device_with(pid, receiver, &mut endpoint_device::Native)
                    .map_err(|_| -abi::errno::EIO)
            }
            4 | 5 => Ok(()),
            6 => ENDPOINT_CONTROLLER
                .fence_devices_with(&mut endpoint_device::Native)
                .map_err(|_| -abi::errno::EIO),
            7 => ENDPOINT_CONTROLLER
                .capture_status_baselines_with(&mut endpoint_queue::Native)
                .map_err(|_| -abi::errno::EIO),
            8 => ENDPOINT_CONTROLLER
                .prepare_positive_window_with(0, &mut endpoint_device::Native)
                .map_err(|_| -abi::errno::EIO),
            9 => owner.ensure(0).map(|_| ()),
            10 => {
                if let Err(error) = owner.check_deadline() {
                    break Err(error);
                }
                match ENDPOINT_CONTROLLER
                    .poll_positive_with(&mut endpoint_device::Native, &mut rq::Proxy(&owner))
                {
                    Ok(Some(_)) => Ok(()),
                    Ok(None) => Err(PENDING),
                    Err(_) => Err(-abi::errno::EIO),
                }
            }
            11 => ENDPOINT_CONTROLLER
                .prepare_denied_window_with(1, &mut endpoint_device::Native)
                .map_err(|_| -abi::errno::EIO),
            12 => owner.ensure(1).map(|_| ()),
            13 => {
                if let Err(error) = owner.check_deadline() {
                    break Err(error);
                }
                match ENDPOINT_CONTROLLER
                    .poll_denied_with(&mut endpoint_device::Native, &mut rq::Proxy(&owner))
                {
                    Ok(true) => Ok(()),
                    Ok(false) => Err(PENDING),
                    Err(_) => Err(-abi::errno::EIO),
                }
            }
            14 => ENDPOINT_CONTROLLER
                .cancel_devices_with(&mut endpoint_device::Native)
                .map_err(|_| -abi::errno::EIO),
            15 if ENDPOINT_CONTROLLER.holds(&GRAPHICS) => owner.ensure(2).map(|_| ()),
            16 if ENDPOINT_CONTROLLER.holds(&GRAPHICS) => {
                if let Err(error) = owner.check_deadline() {
                    break Err(error);
                }
                match ENDPOINT_CONTROLLER.poll_graphics_positive_with(
                    &mut endpoint_device::Native,
                    &mut rq::GraphicsProxy(&owner),
                ) {
                    Ok(Some(_)) => Ok(()),
                    Ok(None) => Err(PENDING),
                    Err(_) => Err(-abi::errno::EIO),
                }
            }
            15 | 16 => Ok(()),
            STORAGE_QUEUE_STEP | NETWORK_QUEUE_STEP
                if ENDPOINT_CONTROLLER.holds(&peripheral_class) =>
            {
                ENDPOINT_CONTROLLER.prepare_peripheral_receiver_queue_with(
                    kind,
                    owner.ensure(peripheral_slot),
                    &mut rq::StorageProxy(&owner),
                )
            }
            STORAGE_DEVICE_STEP | NETWORK_DEVICE_STEP
                if ENDPOINT_CONTROLLER.holds(&peripheral_class) =>
            {
                let receiver = match owner.receiver() {
                    Ok(receiver) => receiver,
                    Err(error) => break Err(error),
                };
                let pid = match kagiroi_rt::process::getpid() {
                    Ok(pid) => pid,
                    Err(_) => break Err(-abi::errno::EIO),
                };
                ENDPOINT_CONTROLLER
                    .prepare_peripheral_device_with(
                        kind,
                        pid,
                        receiver,
                        &mut endpoint_device::Native,
                    )
                    .map_err(|_| -abi::errno::EIO)
            }
            STORAGE_LEASE_STEP | NETWORK_LEASE_STEP
                if ENDPOINT_CONTROLLER.holds(&peripheral_class) =>
            {
                owner.ensure(peripheral_slot).map(|_| ())
            }
            STORAGE_POSITIVE_STEP | NETWORK_POSITIVE_STEP
                if ENDPOINT_CONTROLLER.holds(&peripheral_class) =>
            {
                if let Err(error) = owner.check_deadline() {
                    break Err(error);
                }
                match ENDPOINT_CONTROLLER.poll_peripheral_positive_with(
                    kind,
                    &mut endpoint_device::Native,
                    &mut rq::StorageProxy(&owner),
                ) {
                    Ok(Some(_)) => Ok(()),
                    Ok(None) => Err(PENDING),
                    Err(_) => Err(-abi::errno::EIO),
                }
            }
            STORAGE_QUEUE_STEP
            | STORAGE_DEVICE_STEP
            | STORAGE_LEASE_STEP
            | STORAGE_POSITIVE_STEP
            | NETWORK_QUEUE_STEP
            | NETWORK_DEVICE_STEP
            | NETWORK_LEASE_STEP
            | NETWORK_POSITIVE_STEP => Ok(()),
            17 => owner.close(),
            18 => ENDPOINT_CONTROLLER
                .retire_ram_with(&mut super::endpoint_ram::Native)
                .map_err(|_| -abi::errno::EIO),
            19 => ENDPOINT_CONTROLLER
                .retire_graphics_ram_with(&mut super::endpoint_ram::Native)
                .map_err(|_| -abi::errno::EIO),
            STORAGE_RAM_STEP | NETWORK_RAM_STEP => ENDPOINT_CONTROLLER
                .retire_peripheral_ram_with(kind, &mut super::endpoint_ram::Native)
                .map_err(|_| -abi::errno::EIO),
            REJECTION_AFTER_STEP => {
                let (scope, mapping, _) = match ENDPOINT_CONTROLLER.rejection_material(true) {
                    Ok(v) => v,
                    Err(_) => break Err(-abi::errno::EIO),
                };
                REJECTIONS.after(scope, mapping, &mut super::endpoint_ram::Native)
            }
            EVIDENCE_STEP => {
                let pid = match kagiroi_rt::process::getpid() {
                    Ok(pid) => pid,
                    Err(_) => break Err(-abi::errno::EIO),
                };
                ENDPOINT_CONTROLLER
                    .observe_activation_evidence_with(pid, |request, output| unsafe {
                        kagiroi_rt::sys::raw_syscall3(
                            abi::syscall::SYS_EXO_IOMMU_ACTIVATION_PREPARE_V2,
                            request as *const _ as usize,
                            output.as_mut_ptr() as usize,
                            0,
                        )
                    })
                    .map_err(|_| -abi::errno::EIO)
            }
            22 => ENDPOINT_CONTROLLER
                .commit_activation_with(|request, output| unsafe {
                    kagiroi_rt::sys::raw_syscall3(
                        abi::syscall::SYS_EXO_IOMMU_ACTIVATION_PREPARE_V2,
                        request as *const _ as usize,
                        output.as_mut_ptr() as usize,
                        0,
                    )
                })
                .map_err(|_| -abi::errno::EIO),
            NORMAL_STEP => {
                let pid = match kagiroi_rt::process::getpid() {
                    Ok(v) => v,
                    Err(_) => break Err(-abi::errno::EIO),
                };
                let (scope, receipt) = match ENDPOINT_CONTROLLER.ordinary_dma_scope() {
                    Ok(v) => v,
                    Err(_) => break Err(-abi::errno::EIO),
                };
                NORMAL.run(pid, scope, receipt, &mut super::endpoint_ram::Native)
            }
            _ => break Ok(()),
        };
        match result {
            Ok(()) => {
                let Some(next) = super::endpoint_controller::next_receiver_preflight_step(step)
                else {
                    break Err(-abi::errno::EINVAL);
                };
                STATE.lock().step = next;
            }
            Err(PENDING) => return Ok(NextWake::NEXT_TICK),
            Err(error) => break Err(error),
        }
    };
    let snapshot = owner.snapshot();
    let controller = ENDPOINT_CONTROLLER.snapshot();
    let queues = controller.queues;
    let generation = witness.export_generation;
    let identity = witness.export_identity;
    witness = ENDPOINT_CONTROLLER.device_witness(generation, identity);
    let raw_device_status = witness.status;
    witness.preparation_owner = 11;
    witness.receiver_pid = libos_common::input_bootstrap_export::TARGET_PID;
    witness.status = result.err().unwrap_or(0) as i64;
    witness.preparation_step = (u32::from(STATE.lock().step) << 16) | snapshot.step;
    witness.preparation_status = if raw_device_status != 0 {
        Some(raw_device_status)
    } else {
        snapshot.status.map(|s| s as i64)
    };
    // The block device's steps (24..) are numbered after these and are not
    // activation-record steps.
    if (EVIDENCE_STEP..=NORMAL_STEP).contains(&STATE.lock().step) && witness.status != 0 {
        witness.preparation_owner = 12;
        witness.preparation_status = controller.activation.observed_status.map(|v| v as i64);
    }
    witness.preparation_calls = controller.devices.calls as u32;
    if witness.status != 0 && matches!(STATE.lock().step, 0 | REJECTION_AFTER_STEP) {
        let (step, status, calls) = REJECTIONS.failure_detail();
        witness.preparation_owner = 13;
        witness.preparation_step = (u32::from(STATE.lock().step) << 16) | step;
        witness.preparation_status = status;
        witness.preparation_calls = calls;
    }
    if witness.status != 0 && STATE.lock().step == NORMAL_STEP {
        let (step, status, calls) = NORMAL.failure_detail();
        witness.preparation_owner = 14;
        witness.preparation_step = (u32::from(NORMAL_STEP) << 16) | step;
        witness.preparation_status = status;
        witness.preparation_calls = calls;
    }
    let retired = if controller.ram.phase == Some(super::endpoint_ram::Phase::Retired) {
        2
    } else {
        0
    };
    witness.preparation_detail = u32::from(queues.status_baselines)
        | (controller.devices.fenced as u32) << 2
        | (controller.devices.cancelled as u32) << 4
        | retired << 6;
    witness.rpc_commands = snapshot.commands;
    witness.rpc_replies = snapshot.replies;
    witness.queue_ready = queues.ready_devices as u32;
    witness.queue_stopped = queues.stopped_devices as u32;
    witness.queue_calls = queues.calls as u32;
    witness.receiver_leases = snapshot.leases;
    witness.receiver_terminals = snapshot.terminals;
    witness.receiver_value = snapshot.value;
    witness.receiver_read_performed = snapshot.leases != 0;
    witness.receiver_unprojected = snapshot.resolved && snapshot.leases != 0;
    witness.receiver_removed_status = snapshot.removed_status;
    if let Some(d) = snapshot.descriptor {
        witness.receiver_descriptor_generation = d.generation;
        // Last transport lease may belong to the other device during reset.
        // It must never replace the selected positive-DMA scope.
        if witness.stage == 1 {
            witness.target_address_incarnation = d.address_space_incarnation;
            witness.endpoint = d.endpoint;
            witness.endpoint_resource = d.endpoint_resource;
            witness.endpoint_generation = d.endpoint_incarnation;
        }
    }
    if STATE.lock().step == 16 && witness.status != 0 {
        let Some(failure) = ENDPOINT_CONTROLLER.graphics_positive_failure() else {
            STATE.lock().phase = Phase::Failed;
            return Err(Error::IOError);
        };
        if !failure.write_to(&mut witness) {
            STATE.lock().phase = Phase::Failed;
            return Err(Error::IOError);
        }
    }
    publish(witness).map(|()| NextWake::NOW)
}
/// One pass of the activation steps, and when they can advance next.
pub(super) fn service() -> Result<NextWake> {
    let phase = STATE.lock().phase;
    if phase == Phase::Failed {
        return Err(Error::IOError);
    }
    if phase == Phase::Running {
        return poll_run();
    }
    if matches!(phase, Phase::Mapping | Phase::Published) {
        return Ok(NextWake::IDLE);
    }
    if phase == Phase::Fresh {
        let source = match crate::bootinfo_lite::native_resource_source() {
            Ok(s) => s,
            // This process publishes its BootInfo resources during boot.
            Err(_) => return Ok(NextWake::NEXT_TICK),
        };
        let boot = source.boot_info().map_err(|_| Error::InvalidArgument)?;
        let (_, caps) = unsafe {
            boot.input_evidence_caps(
                libos_common::spawn_policy::ORCHESTRATOROS_PID,
                abi::input_evidence::CONTROLLER,
            )
        }
        .map_err(|_| Error::InvalidArgument)?
        .ok_or(Error::PermissionDenied)?;
        {
            let mut s = STATE.lock();
            s.phase = Phase::Mapping;
            s.caps = Some([caps[0], caps[1], caps[2], caps[3]]);
        }
        for i in 0..4 {
            let va = if i < 2 {
                w::MAILBOX_BASE + i * 4096
            } else {
                w::RECEIVER_IO_BASE + (i - 2) * 4096
            };
            let result = kagiroi_compat_rt::exo_page_map_rootless(
                &caps[i],
                va,
                if i % 2 == 0 {
                    Perm::R | Perm::W
                } else {
                    Perm::R
                },
            );
            STATE.lock().maps[i] = Some(result.is_ok());
            if result.is_err() {
                STATE.lock().phase = Phase::Failed;
                return Err(Error::IOError);
            }
        }
        if !unsafe { w::initialize_mailbox_page(w::MAILBOX_BASE) }
            || !unsafe { w::initialize_mailbox_page(w::RECEIVER_IO_BASE) }
        {
            STATE.lock().phase = Phase::Failed;
            return Err(Error::InvalidArgument);
        }
        STATE.lock().phase = Phase::Waiting;
    }
    let Some((generation, identity)) = (unsafe { w::read_mailbox_ready(w::MAILBOX_BASE + 4096) })
    else {
        return Ok(super::activation_waiting_wake(
            ENDPOINT_CONTROLLER.snapshot().state,
        ));
    };
    let snapshot = ENDPOINT_CONTROLLER.snapshot();
    if snapshot.state == super::State::Quarantined
        || super::ENDPOINT_RECEIVER_BIND_FAILED.load(core::sync::atomic::Ordering::Acquire)
    {
        STATE.lock().phase = Phase::Running;
        let mut witness = ENDPOINT_CONTROLLER.device_witness(generation, identity);
        witness.status = -abi::errno::EIO as i64;
        witness.preparation_owner = 1;
        witness.preparation_step = snapshot.pending_operation.unwrap_or(0);
        witness.preparation_status = snapshot.observed_status.map(|status| status as i64);
        witness.preparation_calls = snapshot.attempted_commands;
        return publish(witness).map(|()| NextWake::NOW);
    }
    if snapshot.state != super::State::TransportPrepared || snapshot.queues.phase.is_some() {
        return Ok(super::activation_waiting_wake(snapshot.state));
    }
    let Some(proc) = ENDPOINT_RECEIVER.lock().clone() else {
        // The native bootstrap creates the receiver in this process.
        return Ok(NextWake::NEXT_TICK);
    };
    {
        let mut s = STATE.lock();
        if s.phase != Phase::Waiting {
            return Ok(NextWake::NOW);
        }
        s.phase = Phase::Running;
    }
    run(generation, identity, proc)
}
