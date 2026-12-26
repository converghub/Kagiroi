//! Initial-root input policy with retained per-endpoint binding custody.
//! Metadata/proposals never construct hardware activation or holder authority.
#![allow(unsafe_code)]
// Device-kind independent endpoint activation: the class table, the Root
// controller and the steps that qualify and bind each class's members.
#[cfg(any(test, all(target_arch = "aarch64", target_os = "none")))]
mod endpoint_activation;
mod endpoint_class;
#[cfg(any(test, all(target_arch = "aarch64", target_os = "none")))]
mod endpoint_controller;
#[cfg(any(test, all(target_arch = "aarch64", target_os = "none")))]
mod endpoint_cpu_mapping;
#[cfg(any(test, all(target_arch = "aarch64", target_os = "none")))]
mod endpoint_device;
#[cfg(any(test, all(target_arch = "aarch64", target_os = "none")))]
mod endpoint_mmio_view;
#[cfg(any(test, all(target_arch = "aarch64", target_os = "none")))]
mod endpoint_queue;
#[cfg(any(test, all(target_arch = "aarch64", target_os = "none")))]
mod endpoint_ram;
#[cfg(all(target_arch = "aarch64", target_os = "none"))]
mod endpoint_receiver_queue;
#[cfg(any(test, all(target_arch = "aarch64", target_os = "none")))]
mod endpoint_receiver_refusal;
#[cfg(any(test, all(target_arch = "aarch64", target_os = "none")))]
mod endpoint_rejections;
#[cfg(all(target_arch = "aarch64", target_os = "none"))]
mod endpoint_witness;
#[cfg(any(test, all(target_arch = "aarch64", target_os = "none")))]
mod ordinary_dma;
// The GPU class's own Root preparation and positive window.
#[cfg(any(test, all(target_arch = "aarch64", target_os = "none")))]
mod graphics_controller;
#[cfg(any(test, all(target_arch = "aarch64", target_os = "none")))]
mod graphics_probe;
// The block-device class's positive window (its Root preparation shares
// `graphics_controller`).
#[cfg(any(test, all(target_arch = "aarch64", target_os = "none")))]
mod storage_probe;
// Display input delivery and stop: the binding projection, the observer
// window and the parent lifecycle of the INPUT and GRAPHICS bindings.
mod input_lifecycle;
mod input_projection;
pub(crate) use input_projection::display_input_bindings;
mod input_target;
pub(crate) use input_lifecycle::InputLifecycleOwner;
pub(crate) use input_target::InputTargetOwner;
use libos_common::input_parent_service_diagnostic::{
    self as parent_diagnostic, Stage as ParentStage,
};
#[used]
#[unsafe(no_mangle)]
pub static KAGIROI_INPUT_PARENT_SERVICE_DIAGNOSTIC_V2: parent_diagnostic::Memory =
    parent_diagnostic::Memory::new();
static INPUT_LIFECYCLE_OWNER: spin::Mutex<Option<alloc::sync::Arc<InputLifecycleOwner>>> =
    spin::Mutex::new(None);
#[cfg(any(test, all(target_arch = "aarch64", target_os = "none")))]
static ENDPOINT_RECEIVER: spin::Mutex<Option<alloc::sync::Arc<ioos::proc::ProcCap>>> =
    spin::Mutex::new(None);
#[cfg(any(test, all(target_arch = "aarch64", target_os = "none")))]
static ENDPOINT_RECEIVER_BIND_FAILED: core::sync::atomic::AtomicBool =
    core::sync::atomic::AtomicBool::new(false);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum EndpointActivationReadiness {
    Pending,
    Ready,
    Failed,
    IrqUnavailable(InputIrqUnavailableReason),
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum InputIrqUnavailableReason {
    SourceUnavailable,
    SourceInvalid,
    DiscoveryMissing,
    DiscoveryRejected(u32),
    EndpointRouteMissingOrMismatched,
}
/// When a device stage machine can advance next. The endpoint activation
/// steps and the Display input stop path return it from
/// [`service_input_lifecycle`]; the native bootstrap driver reports its own.
/// The caller's wait loop combines them with [`NextWake::or`]. It is a
/// scheduling input only: it grants nothing and proves nothing.
///
/// No step has a deadline of its own: the receiver's activation budget is
/// checked by the step that polls (`tick`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct NextWake {
    /// This call advanced, so a machine that reads its result (Display
    /// readiness, native creation, initial-image cleanup) can advance before
    /// the caller waits.
    pub(crate) now: bool,
    /// Unfinished work reads memory that another party writes without a
    /// doorbell: DiagnosticsOS's export mailbox and receiver reply pages, a
    /// device used ring read through the receiver's lease, the observer's
    /// acknowledgement page, a Kernel deferral while the receiver holds its
    /// own access, or a preparation that this process's other stages finish
    /// during boot. The caller runs the machine again at its next timer tick.
    pub(crate) tick: bool,
    /// Waitset bits whose signal can advance the machine or start its next
    /// request. With `!now && !tick`, zero bits means nothing is pending.
    pub(crate) events: u64,
}
impl NextWake {
    pub(crate) const IDLE: Self = Self {
        now: false,
        tick: false,
        events: 0,
    };
    pub(crate) const NOW: Self = Self {
        now: true,
        ..Self::IDLE
    };
    pub(crate) const NEXT_TICK: Self = Self {
        tick: true,
        ..Self::IDLE
    };
    pub(crate) const fn event(bits: u64) -> Self {
        Self {
            events: bits,
            ..Self::IDLE
        }
    }
    /// The condition that wakes for both `self` and `other`.
    pub(crate) const fn or(self, other: Self) -> Self {
        Self {
            now: self.now || other.now,
            tick: self.tick || other.tick,
            events: self.events | other.events,
        }
    }
}
/// The activation steps' condition before the receiver's lease run starts.
/// A controller that will never activate leaves nothing pending. Otherwise
/// DiagnosticsOS's export mailbox, this process's controller preparation and
/// its receiver creation are read again on the next tick.
#[cfg(any(test, all(target_arch = "aarch64", target_os = "none")))]
fn activation_waiting_wake(controller: State) -> NextWake {
    match controller {
        State::AbiUnavailable
        | State::IommuRuntimeUnavailable
        | State::NoPciInput
        | State::UnsupportedTopology(_)
        | State::Retired => NextWake::IDLE,
        _ => NextWake::NEXT_TICK,
    }
}
#[cfg(all(target_arch = "aarch64", target_os = "none"))]
fn display_irq_readiness() -> EndpointActivationReadiness {
    use InputIrqUnavailableReason as R;
    let failure = |reason| EndpointActivationReadiness::IrqUnavailable(reason);
    let source = match crate::bootinfo_lite::native_resource_source() {
        Ok(s) => s,
        Err(_) => return failure(R::SourceUnavailable),
    };
    let boot = match source.boot_info() {
        Ok(b) => b,
        Err(_) => return failure(R::SourceInvalid),
    };
    let pid = libos_common::spawn_policy::ORCHESTRATOROS_PID;
    let status = match boot.pci_irq_discovery_for_target(pid) {
        Ok(Some(s)) => s,
        Ok(None) => return failure(R::DiscoveryMissing),
        Err(_) => return failure(R::SourceInvalid),
    };
    if status.code != abi::pci_irq::DISCOVERY_READY {
        return failure(R::DiscoveryRejected(status.code));
    }
    let view = match boot.pci_irq_grants_for_target(pid) {
        Ok(Some(v)) => v,
        _ => return failure(R::EndpointRouteMissingOrMismatched),
    };
    if !ENDPOINT_CONTROLLER.irq_routes_match(&view) {
        return failure(R::EndpointRouteMissingOrMismatched);
    }
    EndpointActivationReadiness::Ready
}
/// Kernel-sealed firmware metadata, independent of the IOMMU Runtime: the
/// BootInfo PCI IRQ grant record exists only for DTB endpoints behind a
/// virtio-iommu. It is read as data here and grants no authority.
#[cfg(any(test, all(target_arch = "aarch64", target_os = "none")))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum FirmwareIommuEndpoints {
    Absent,
    PresentOrUnknown,
}
#[cfg(all(target_arch = "aarch64", target_os = "none"))]
fn firmware_iommu_endpoints() -> FirmwareIommuEndpoints {
    let Ok(source) = crate::bootinfo_lite::native_resource_source() else {
        return FirmwareIommuEndpoints::PresentOrUnknown;
    };
    let Ok(boot) = source.boot_info() else {
        return FirmwareIommuEndpoints::PresentOrUnknown;
    };
    let grants = boot.pci_irq_grants_for_target(libos_common::spawn_policy::ORCHESTRATOROS_PID);
    if matches!(grants, Ok(None)) {
        FirmwareIommuEndpoints::Absent
    } else {
        FirmwareIommuEndpoints::PresentOrUnknown
    }
}
/// Controller-local readiness; `None` defers to the activation/IRQ witnesses.
/// Discovery needs the Root, so an unavailable Runtime never saw a PCI input.
/// It is Ready only when firmware also places no endpoint behind an IOMMU;
/// otherwise a PCI device needs the missing Runtime and readiness fails closed.
#[cfg(any(test, all(target_arch = "aarch64", target_os = "none")))]
fn controller_display_readiness(
    snapshot: &endpoint_controller::Snapshot,
    firmware: impl FnOnce() -> FirmwareIommuEndpoints,
) -> Option<EndpointActivationReadiness> {
    match snapshot.state {
        State::AbiUnavailable | State::NoPciInput => Some(EndpointActivationReadiness::Ready),
        State::IommuRuntimeUnavailable => Some(
            if snapshot.discovered_inputs == 0 && firmware() == FirmwareIommuEndpoints::Absent {
                EndpointActivationReadiness::Ready
            } else {
                EndpointActivationReadiness::Failed
            },
        ),
        State::Quarantined => Some(EndpointActivationReadiness::Failed),
        _ => None,
    }
}
/// Whether Display may receive the input bindings, from the activation's own
/// result alone: the steps ended without failure, the ordinary DMA operation
/// finished and the Kernel holds the commit. No observation record, export or
/// host acknowledgement is an input.
#[cfg(any(test, all(target_arch = "aarch64", target_os = "none")))]
fn activation_readiness(
    steps_failed: bool,
    outcome: Option<i64>,
    ordinary_dma_finished: bool,
    committed: bool,
) -> EndpointActivationReadiness {
    if steps_failed || outcome.is_some_and(|status| status != 0) {
        EndpointActivationReadiness::Failed
    } else if ordinary_dma_finished && committed {
        EndpointActivationReadiness::Ready
    } else {
        EndpointActivationReadiness::Pending
    }
}
pub(crate) fn display_input_readiness() -> EndpointActivationReadiness {
    #[cfg(all(target_arch = "aarch64", target_os = "none"))]
    {
        let s = ENDPOINT_CONTROLLER.snapshot();
        if let Some(readiness) = controller_display_readiness(&s, firmware_iommu_endpoints) {
            return readiness;
        }
        match endpoint_witness::cohort_readiness() {
            EndpointActivationReadiness::Ready => display_irq_readiness(),
            other => other,
        }
    }
    #[cfg(not(all(target_arch = "aarch64", target_os = "none")))]
    {
        EndpointActivationReadiness::Ready
    }
}
pub(crate) fn display_receiver_required() -> bool {
    #[cfg(any(test, all(target_arch = "aarch64", target_os = "none")))]
    {
        ENDPOINT_CONTROLLER.snapshot().discovered_inputs != 0
    }
    #[cfg(not(any(test, all(target_arch = "aarch64", target_os = "none"))))]
    {
        false
    }
}

pub(crate) fn storage_receiver_required() -> bool {
    #[cfg(any(test, all(target_arch = "aarch64", target_os = "none")))]
    {
        ENDPOINT_CONTROLLER.holds(&endpoint_class::STORAGE)
    }
    #[cfg(not(any(test, all(target_arch = "aarch64", target_os = "none"))))]
    {
        false
    }
}

pub(crate) fn network_receiver_required() -> bool {
    #[cfg(any(test, all(target_arch = "aarch64", target_os = "none")))]
    {
        ENDPOINT_CONTROLLER.holds(&endpoint_class::NETWORK)
    }
    #[cfg(not(any(test, all(target_arch = "aarch64", target_os = "none"))))]
    {
        false
    }
}

pub(crate) fn endpoint_receiver_required() -> bool {
    display_receiver_required() || storage_receiver_required() || network_receiver_required()
}

/// Storage can start without a binding if there is no storage cohort member.
/// A retained endpoint must finish the cohort qualification before creation.
pub(crate) fn storage_projection_readiness() -> EndpointActivationReadiness {
    #[cfg(all(target_arch = "aarch64", target_os = "none"))]
    if storage_receiver_required() {
        if ENDPOINT_CONTROLLER.snapshot().state == State::Quarantined {
            return EndpointActivationReadiness::Failed;
        }
        return match endpoint_witness::cohort_readiness() {
            EndpointActivationReadiness::Ready
                if ENDPOINT_CONTROLLER
                    .peripheral_block(endpoint_controller::Peripheral::Block)
                    .is_some() =>
            {
                EndpointActivationReadiness::Failed
            }
            readiness => readiness,
        };
    }
    EndpointActivationReadiness::Ready
}

pub(crate) fn network_projection_readiness() -> EndpointActivationReadiness {
    #[cfg(all(target_arch = "aarch64", target_os = "none"))]
    if network_receiver_required() {
        if ENDPOINT_CONTROLLER.snapshot().state == State::Quarantined {
            return EndpointActivationReadiness::Failed;
        }
        return match endpoint_witness::cohort_readiness() {
            EndpointActivationReadiness::Ready
                if ENDPOINT_CONTROLLER
                    .peripheral_block(endpoint_controller::Peripheral::Network)
                    .is_some() =>
            {
                EndpointActivationReadiness::Failed
            }
            readiness => readiness,
        };
    }
    EndpointActivationReadiness::Ready
}

pub(crate) fn retain_input_receiver(proc: &ioos::proc::ProcCap) -> libos_common::Result<()> {
    #[cfg(any(test, all(target_arch = "aarch64", target_os = "none")))]
    {
        if proc.pid() != libos_common::spawn_policy::DIAGNOSTICSOS_PID {
            ENDPOINT_RECEIVER_BIND_FAILED.store(true, core::sync::atomic::Ordering::Release);
            return Err(libos_common::Error::PermissionDenied);
        }
        let actual = alloc::sync::Arc::new(proc.clone());
        endpoint_device::Receiver::from_proc(actual.clone()).map_err(|_| {
            ENDPOINT_RECEIVER_BIND_FAILED.store(true, core::sync::atomic::Ordering::Release);
            libos_common::Error::PermissionDenied
        })?;
        let mut held = ENDPOINT_RECEIVER.lock();
        if let Some(old) = held.as_ref() {
            if old.pid() == actual.pid() && old.root_authority() == actual.root_authority() {
                return Ok(());
            }
            ENDPOINT_RECEIVER_BIND_FAILED.store(true, core::sync::atomic::Ordering::Release);
            return Err(libos_common::Error::PermissionDenied);
        }
        *held = Some(actual);
        Ok(())
    }
    #[cfg(not(any(test, all(target_arch = "aarch64", target_os = "none"))))]
    {
        let _ = proc;
        Ok(())
    }
}

pub(crate) fn input_receiver_retirement_resolved(pid: u32) -> bool {
    #[cfg(any(test, all(target_arch = "aarch64", target_os = "none")))]
    {
        if ENDPOINT_RECEIVER
            .lock()
            .as_ref()
            .is_none_or(|p| p.pid() != pid)
        {
            return true;
        }
        !ENDPOINT_RECEIVER_BIND_FAILED.load(core::sync::atomic::Ordering::Acquire)
            && ENDPOINT_CONTROLLER.receiver_retirement_resolved(pid)
            && {
                #[cfg(all(target_arch = "aarch64", target_os = "none"))]
                {
                    endpoint_witness::receiver_retirement_resolved(pid)
                }
                #[cfg(not(all(target_arch = "aarch64", target_os = "none")))]
                {
                    true
                }
            }
    }
    #[cfg(not(any(test, all(target_arch = "aarch64", target_os = "none"))))]
    {
        let _ = pid;
        true
    }
}

pub(crate) fn input_lifecycle_owner_for_plan(
    plan: &libos_common::namespace_plan::NamespaceProvisioningPlan,
) -> Result<Option<alloc::sync::Arc<InputLifecycleOwner>>, ProjectionError> {
    if !plan
        .iommu_bindings()
        .iter()
        .any(|g| g.purpose == abi::iommu_bootinfo::PURPOSE_INPUT)
    {
        return Ok(None);
    }
    let owner = INPUT_LIFECYCLE_OWNER
        .lock()
        .clone()
        .ok_or(ProjectionError::NotReady)?;
    if !owner.matches_plan(plan) {
        return Err(ProjectionError::InvalidScope);
    }
    Ok(Some(owner))
}

#[cfg(any(test, all(target_arch = "aarch64", target_os = "none")))]
fn input_lifecycle_abi_available(status: isize, words: &[u64; 16]) -> bool {
    let header = unsafe {
        core::ptr::read_unaligned(words.as_ptr().cast::<abi::bootinfo::ExoAbiHeaderV1>())
    };
    let offset = core::mem::size_of::<abi::bootinfo::ExoAbiHeaderV1>();
    let features =
        unsafe { core::ptr::read_unaligned(words.as_ptr().cast::<u8>().add(offset).cast::<u64>()) };
    let required = abi::version::EXO_ABI_FEATURE_EVENTTX_PROJECTION_V1
        | abi::version::EXO_ABI_FEATURE_EVENTTX_OBSERVE_V1;
    status == 0
        && header.magic == abi::version::EXO_ABI_MAGIC
        && header.arch_id == abi::version::EXO_ABI_ARCH_AARCH64
        && header.abi_major == abi::version::EXO_ABI_MAJOR
        && header.abi_minor >= abi::version::EXO_ABI_MINOR
        && header.endian == abi::version::EXO_ABI_ENDIAN_LE
        && header.ptr_width == abi::version::EXO_ABI_PTR_WIDTH_64
        && header.callconv == abi::version::EXO_ABI_CALLCONV_AAPCS64
        && header.reserved0 == 0
        && header.feature_bits_len == 1
        && header.header_len as usize == offset + 8
        && features & required == required
}

fn append_input_lifecycle_proposal(
    plan: &mut libos_common::namespace_plan::NamespaceProvisioningPlan,
) -> Result<(), ProjectionError> {
    if !plan
        .iommu_bindings()
        .iter()
        .any(|g| g.purpose == abi::iommu_bootinfo::PURPOSE_INPUT)
    {
        return Ok(());
    }
    if let Some(owner) = INPUT_LIFECYCLE_OWNER.lock().as_ref() {
        return if owner.matches_plan(plan) {
            Ok(())
        } else {
            Err(ProjectionError::Replay)
        };
    }
    #[cfg(all(target_arch = "aarch64", target_os = "none"))]
    {
        let _ = crate::spawn_server::create_diagnostic::step(
            plan.bootstrap_reserved_target_pid(),
            libos_common::input_create_diagnostic::Frontier::LifecycleAvailability,
            || Ok(()),
        );
        let mut words = [0u64; 16];
        let status = unsafe {
            kagiroi_rt::sys::raw_syscall3(
                abi::syscall::SYS_EXO_ABI_QUERY,
                words.as_mut_ptr() as usize,
                core::mem::size_of_val(&words),
                0,
            )
        };
        if !input_lifecycle_abi_available(status, &words) {
            return Err(ProjectionError::NotReady);
        }
        let pid = kagiroi_rt::process::getpid().map_err(|_| ProjectionError::NotReady)?;
        let owner = alloc::sync::Arc::new(
            InputLifecycleOwner::new(pid, plan).map_err(|_| ProjectionError::InvalidScope)?,
        );
        {
            let mut retained = INPUT_LIFECYCLE_OWNER.lock();
            if retained.is_some() {
                return Err(ProjectionError::Replay);
            }
            *retained = Some(owner.clone());
        }
        let record = crate::spawn_server::create_diagnostic::step(
            plan.bootstrap_reserved_target_pid(),
            libos_common::input_create_diagnostic::Frontier::LifecycleChannels,
            || owner.prepare_with(&mut input_lifecycle::Native { pid }),
        )
        .map_err(|_| ProjectionError::NotReady)?;
        plan.add_input_lifecycle(record)
            .map_err(|_| ProjectionError::InvalidScope)?;
        Ok(())
    }
    #[cfg(not(all(target_arch = "aarch64", target_os = "none")))]
    {
        let _ = plan;
        Err(ProjectionError::NotReady)
    }
}

/// Seal only after BootInfo projection has added its exact source/readonly
/// deliveries. The retained lifecycle owner cannot bind an earlier plan.
pub(crate) fn seal_input_lifecycle_creation_plan(
    plan: &libos_common::namespace_plan::NamespaceProvisioningPlan,
) -> Result<(), ProjectionError> {
    if plan.input_lifecycle().is_none() {
        return Ok(());
    }
    let owner = INPUT_LIFECYCLE_OWNER
        .lock()
        .clone()
        .ok_or(ProjectionError::NotReady)?;
    owner
        .seal_plan(plan)
        .map_err(|_| ProjectionError::InvalidScope)
}

/// One pass of the endpoint activation steps and the Display input stop
/// path. Returns when either can advance next; an error is a failed machine
/// that no wake can advance.
pub(crate) fn service_input_lifecycle() -> libos_common::Result<NextWake> {
    let attempt = KAGIROI_INPUT_PARENT_SERVICE_DIAGNOSTIC_V2.attempt();
    let result = (|| {
        attempt.stage(ParentStage::Witness);
        #[cfg(all(target_arch = "aarch64", target_os = "none"))]
        let activation = endpoint_witness::service()?;
        #[cfg(not(all(target_arch = "aarch64", target_os = "none")))]
        let activation = NextWake::IDLE;
        #[cfg(all(target_arch = "aarch64", target_os = "none"))]
        {
            attempt.stage(ParentStage::Receiver);
            if ENDPOINT_RECEIVER_BIND_FAILED.load(core::sync::atomic::Ordering::Acquire) {
                return Err(libos_common::Error::IOError);
            }
        }
        let Some(owner) = INPUT_LIFECYCLE_OWNER.lock().clone() else {
            attempt.stage(ParentStage::Witness);
            #[cfg(all(target_arch = "aarch64", target_os = "none"))]
            let activation = activation.or(endpoint_witness::service()?);
            attempt.stage(ParentStage::OwnerAbsent);
            return Ok((false, activation));
        };
        attempt.stage(ParentStage::Owner);
        owner
            .service(&attempt)
            .map(|(completed, stop)| (completed, activation.or(stop)))
    })();
    attempt.finish(result.map(|(completed, _)| completed));
    result.map(|(_, wake)| wake)
}

pub(crate) fn revoke_input_source(cap: &abi::capability::CapToken) -> isize {
    #[cfg(all(target_arch = "aarch64", target_os = "none"))]
    {
        unsafe {
            kagiroi_rt::sys::raw_syscall3(
                abi::syscall::SYS_EXO_REVOKE,
                cap as *const _ as usize,
                0,
                0,
            )
        }
    }
    #[cfg(not(all(target_arch = "aarch64", target_os = "none")))]
    {
        let _ = cap;
        -abi::errno::ENOSYS
    }
}

fn retire_endpoint_controller(
    attempt: &parent_diagnostic::Attempt<'_>,
) -> libos_common::Result<libos_common::input_lifecycle::RetirementProgressV1> {
    #[cfg(all(target_arch = "aarch64", target_os = "none"))]
    {
        attempt.stage(ParentStage::StopQueues);
        ENDPOINT_CONTROLLER
            .stop_queues_with(&mut endpoint_queue::Native)
            .map_err(|_| libos_common::Error::IOError)?;
        attempt.stage(ParentStage::CancelDevices);
        ENDPOINT_CONTROLLER
            .cancel_devices_with(&mut endpoint_device::Native)
            .map_err(|_| libos_common::Error::IOError)?;
        // The Root holds no device MMIO of its own: the receiver's leases were
        // closed by the activation steps.
        attempt.stage(ParentStage::RetireRam);
        ENDPOINT_CONTROLLER
            .retire_ram_with(&mut endpoint_ram::Native)
            .map_err(|_| libos_common::Error::IOError)?;
        attempt.stage(ParentStage::Activation);
        if ENDPOINT_CONTROLLER.committed_activation() {
            ENDPOINT_CONTROLLER
                .retire_committed_activation_with(endpoint_activation::native_retirement)
                .map_err(|_| libos_common::Error::IOError)?;
        } else {
            ENDPOINT_CONTROLLER
                .abort_activation_with(endpoint_activation::native)
                .map_err(|_| libos_common::Error::IOError)?;
        }
        attempt.stage(ParentStage::Controller);
        ENDPOINT_CONTROLLER
            .retire_with(|request| {
                let mut reply = abi::iommu_control::Reply::empty();
                let status = unsafe {
                    kagiroi_rt::sys::raw_syscall3(
                        abi::syscall::SYS_EXO_IOMMU_CONTROL_V2,
                        request as *const _ as usize,
                        &mut reply as *mut _ as usize,
                        0,
                    )
                };
                attempt.raw_status(status);
                endpoint_controller::ControlOutcome { status, reply }
            })
            .map_err(|_| libos_common::Error::IOError)?;
        Ok(libos_common::input_lifecycle::RetirementProgressV1::Complete)
    }
    #[cfg(not(all(target_arch = "aarch64", target_os = "none")))]
    {
        let _ = attempt;
        Err(libos_common::Error::PermissionDenied)
    }
}
#[cfg(any(test, all(target_arch = "aarch64", target_os = "none")))]
pub(crate) use endpoint_controller::Error as InputPlanError;
#[cfg(all(target_arch = "aarch64", target_os = "none"))]
use endpoint_controller::{ConfigOutcome, ControlOutcome};
#[cfg(any(test, all(target_arch = "aarch64", target_os = "none")))]
use endpoint_controller::{EndpointController, State};
pub(crate) use input_projection::{
    EndpointProjectionOwner, Operation as EndpointProjectionOperation,
    Outcome as EndpointProjectionOutcome, ProjectionError,
    invoke_kernel as invoke_endpoint_projection_kernel,
};
#[cfg(not(any(test, all(target_arch = "aarch64", target_os = "none"))))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum InputPlanError {
    InvalidPlan,
}

#[cfg(any(test, all(target_arch = "aarch64", target_os = "none")))]
static ENDPOINT_CONTROLLER: EndpointController = EndpointController::new();
#[cfg(all(target_arch = "aarch64", target_os = "none"))]
static GRAPHICS_CONTROLLER: graphics_controller::Controller =
    graphics_controller::Controller::graphics();
#[cfg(all(target_arch = "aarch64", target_os = "none"))]
static STORAGE_CONTROLLER: graphics_controller::Controller =
    graphics_controller::Controller::storage();
#[cfg(all(target_arch = "aarch64", target_os = "none"))]
static NETWORK_CONTROLLER: graphics_controller::Controller =
    graphics_controller::Controller::network();

#[cfg(test)]
pub(crate) fn modeled_input_projection_fixture_for_test() -> (
    libos_common::namespace_plan::NamespaceProvisioningPlan,
    abi::capability::CapToken,
    EndpointProjectionOwner,
) {
    input_projection::fixture()
}
#[cfg(test)]
pub(crate) use input_projection::modeled_outcome as modeled_input_projection_outcome_for_test;

fn selected_projection_operands(
    plan: &libos_common::namespace_plan::NamespaceProvisioningPlan,
) -> Result<input_projection::Operands, ProjectionError> {
    #[cfg(any(test, all(target_arch = "aarch64", target_os = "none")))]
    {
        ENDPOINT_CONTROLLER
            .projection_operands(plan)
            .map_err(|_| ProjectionError::NotReady)
    }
    #[cfg(not(any(test, all(target_arch = "aarch64", target_os = "none"))))]
    {
        let _ = plan;
        Err(ProjectionError::NotReady)
    }
}

pub(crate) fn prepare_input_projection(
    plan: &libos_common::namespace_plan::NamespaceProvisioningPlan,
) -> Result<Option<EndpointProjectionOwner>, ProjectionError> {
    if !plan
        .iommu_bindings()
        .iter()
        .any(|g| g.purpose == abi::iommu_bootinfo::PURPOSE_INPUT)
    {
        return Ok(None);
    }
    selected_projection_operands(plan)
        .and_then(|operands| EndpointProjectionOwner::prepare(operands, plan))
        .map(Some)
}

pub(crate) fn prepare_storage_projection(
    plan: &libos_common::namespace_plan::NamespaceProvisioningPlan,
) -> Result<EndpointProjectionOwner, ProjectionError> {
    #[cfg(any(test, all(target_arch = "aarch64", target_os = "none")))]
    {
        let (operand, _) = ENDPOINT_CONTROLLER
            .peripheral_projection_operands(
                if plan.bootstrap_reserved_target_pid()
                    == Some(libos_common::spawn_policy::NETWORKOS_PID)
                {
                    endpoint_controller::Peripheral::Network
                } else {
                    endpoint_controller::Peripheral::Block
                },
                plan,
            )
            .map_err(|_| ProjectionError::NotReady)?;
        EndpointProjectionOwner::prepare_storage(operand, plan)
    }
    #[cfg(not(any(test, all(target_arch = "aarch64", target_os = "none"))))]
    {
        let _ = plan;
        Err(ProjectionError::NotReady)
    }
}

pub(crate) fn storage_transport_proposal(
    plan: &libos_common::namespace_plan::NamespaceProvisioningPlan,
) -> Result<abi::virtio_pci_bootinfo::StorageTransportEntryV1, ProjectionError> {
    #[cfg(any(test, all(target_arch = "aarch64", target_os = "none")))]
    {
        ENDPOINT_CONTROLLER
            .storage_transport_entry(plan)
            .map_err(|_| ProjectionError::NotReady)
    }
    #[cfg(not(any(test, all(target_arch = "aarch64", target_os = "none"))))]
    {
        let _ = plan;
        Err(ProjectionError::NotReady)
    }
}

pub(crate) fn network_transport_proposal(
    plan: &libos_common::namespace_plan::NamespaceProvisioningPlan,
) -> Result<abi::virtio_pci_bootinfo::NetworkTransportEntryV1, ProjectionError> {
    #[cfg(any(test, all(target_arch = "aarch64", target_os = "none")))]
    {
        ENDPOINT_CONTROLLER
            .network_transport_entry(plan)
            .map_err(|_| ProjectionError::NotReady)
    }
    #[cfg(not(any(test, all(target_arch = "aarch64", target_os = "none"))))]
    {
        let _ = plan;
        Err(ProjectionError::NotReady)
    }
}

pub(crate) fn storage_endpoint_for_boot_irq() -> Option<u32> {
    #[cfg(any(test, all(target_arch = "aarch64", target_os = "none")))]
    {
        ENDPOINT_CONTROLLER.peripheral_endpoint(endpoint_controller::Peripheral::Block)
    }
    #[cfg(not(any(test, all(target_arch = "aarch64", target_os = "none"))))]
    {
        None
    }
}

pub(crate) fn network_endpoint_for_boot_irq() -> Option<u32> {
    #[cfg(any(test, all(target_arch = "aarch64", target_os = "none")))]
    {
        ENDPOINT_CONTROLLER.peripheral_endpoint(endpoint_controller::Peripheral::Network)
    }
    #[cfg(not(any(test, all(target_arch = "aarch64", target_os = "none"))))]
    {
        None
    }
}

pub(crate) fn input_transport_proposal(
    plan: &libos_common::namespace_plan::NamespaceProvisioningPlan,
) -> Result<Option<[abi::iommu_bootinfo::InputTransportEntryV2; 2]>, ProjectionError> {
    if !plan
        .iommu_bindings()
        .iter()
        .any(|g| g.purpose == abi::iommu_bootinfo::PURPOSE_INPUT)
    {
        return Ok(None);
    }
    #[cfg(any(test, all(target_arch = "aarch64", target_os = "none")))]
    {
        ENDPOINT_CONTROLLER
            .transport_entries(plan)
            .map(Some)
            .map_err(|_| ProjectionError::NotReady)
    }
    #[cfg(not(any(test, all(target_arch = "aarch64", target_os = "none"))))]
    {
        Err(ProjectionError::NotReady)
    }
}

pub(crate) fn graphics_transport_proposal(
    plan: &libos_common::namespace_plan::NamespaceProvisioningPlan,
) -> Result<Option<abi::graphics_bootinfo::GraphicsTransportEntryV1>, ProjectionError> {
    if !plan
        .iommu_bindings()
        .iter()
        .any(|grant| grant.purpose == abi::iommu_bootinfo::PURPOSE_DISPLAY)
    {
        return Ok(None);
    }
    #[cfg(any(test, all(target_arch = "aarch64", target_os = "none")))]
    {
        ENDPOINT_CONTROLLER
            .graphics_transport_entry(plan)
            .map_err(|_| ProjectionError::NotReady)
    }
    #[cfg(not(any(test, all(target_arch = "aarch64", target_os = "none"))))]
    {
        Err(ProjectionError::NotReady)
    }
}

#[cfg(test)]
pub(crate) fn modeled_graphics_transport_for_test() -> (
    libos_common::namespace_plan::NamespaceProvisioningPlan,
    [abi::iommu_bootinfo::InputTransportEntryV2; 2],
    abi::graphics_bootinfo::GraphicsTransportEntryV1,
) {
    let (controller, mut port) = graphics_controller::tests::fixture(&[true, true, false]);
    controller
        .prepare_graphics_with(&graphics_controller::Controller::graphics(), &mut port)
        .unwrap();
    let mut plan = libos_common::namespace_plan::NamespaceProvisioningPlan::root();
    plan.select_bootstrap_reserved_target(libos_common::spawn_policy::DISPLAYOS_PID)
        .unwrap();
    controller.append_display_plan(&mut plan).unwrap();
    let input = controller.transport_entries(&plan).unwrap();
    let graphics = controller.graphics_transport_entry(&plan).unwrap().unwrap();
    (plan, input, graphics)
}

#[cfg(test)]
pub(crate) fn modeled_input_transport_for_test() -> (
    libos_common::namespace_plan::NamespaceProvisioningPlan,
    [abi::iommu_bootinfo::InputTransportEntryV2; 2],
) {
    let controller = EndpointController::new();
    let mut kernel = endpoint_controller::tests::ModelKernel::new(&[false, true, false, true]);
    controller.prepare(|r| kernel.invoke(r)).unwrap();
    controller
        .prepare_transport(|r| kernel.read_config(r))
        .unwrap();
    let mut plan = libos_common::namespace_plan::NamespaceProvisioningPlan::root();
    plan.select_bootstrap_reserved_target(libos_common::spawn_policy::DISPLAYOS_PID)
        .unwrap();
    controller.append_display_plan(&mut plan).unwrap();
    let entries = controller.transport_entries(&plan).unwrap();
    (plan, entries)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum InputPlanDisposition {
    #[cfg(any(test, all(target_arch = "aarch64", target_os = "none")))]
    NoPciInput,
    UnavailableBeforeDiscovery,
    #[cfg(any(test, all(target_arch = "aarch64", target_os = "none")))]
    BindingProposal,
}

pub(crate) fn publish_create_diagnostic(record: libos_common::input_create_diagnostic::Record) {
    #[cfg(all(target_arch = "aarch64", target_os = "none"))]
    endpoint_witness::publish_create_diagnostic(record);
    #[cfg(not(all(target_arch = "aarch64", target_os = "none")))]
    let _ = record;
}

pub(crate) fn append_display_binding_proposal(
    plan: &mut libos_common::namespace_plan::NamespaceProvisioningPlan,
) -> Result<InputPlanDisposition, InputPlanError> {
    #[cfg(any(test, all(target_arch = "aarch64", target_os = "none")))]
    {
        #[cfg(all(target_arch = "aarch64", target_os = "none"))]
        if display_input_readiness() != EndpointActivationReadiness::Ready {
            return Err(InputPlanError::NotReady);
        }
        let disposition = append_display_binding_proposal_with(&ENDPOINT_CONTROLLER, plan)?;
        append_input_lifecycle_proposal(plan).map_err(|_| InputPlanError::NotReady)?;
        Ok(disposition)
    }
    #[cfg(not(any(test, all(target_arch = "aarch64", target_os = "none"))))]
    {
        if plan.bootstrap_reserved_target_pid() != Some(libos_common::spawn_policy::DISPLAYOS_PID)
            || !plan.iommu_bindings().is_empty()
            || plan.namespace_config().pid.raw() == abi::namespace::NAMESPACE_UNBOUND
        {
            return Err(InputPlanError::InvalidPlan);
        }
        // There is no supported controller on this architecture/host. Grant
        // no input authority; the existing CPU role remains separately scoped.
        Ok(InputPlanDisposition::UnavailableBeforeDiscovery)
    }
}

pub(crate) fn append_storage_binding_proposal(
    plan: &mut libos_common::namespace_plan::NamespaceProvisioningPlan,
) -> Result<(), InputPlanError> {
    #[cfg(any(test, all(target_arch = "aarch64", target_os = "none")))]
    {
        ENDPOINT_CONTROLLER.append_peripheral_plan(
            endpoint_controller::Peripheral::Block,
            plan,
            storage_projection_readiness(),
        )
    }
    #[cfg(not(any(test, all(target_arch = "aarch64", target_os = "none"))))]
    {
        if plan.bootstrap_reserved_target_pid() != Some(libos_common::spawn_policy::STORAGEOS_PID)
            || !plan.iommu_bindings().is_empty()
            || plan.namespace_config().pid.raw() == abi::namespace::NAMESPACE_UNBOUND
        {
            return Err(InputPlanError::InvalidPlan);
        }
        Ok(())
    }
}

pub(crate) fn append_network_binding_proposal(
    plan: &mut libos_common::namespace_plan::NamespaceProvisioningPlan,
) -> Result<(), InputPlanError> {
    #[cfg(any(test, all(target_arch = "aarch64", target_os = "none")))]
    {
        ENDPOINT_CONTROLLER.append_peripheral_plan(
            endpoint_controller::Peripheral::Network,
            plan,
            network_projection_readiness(),
        )
    }
    #[cfg(not(any(test, all(target_arch = "aarch64", target_os = "none"))))]
    {
        if plan.bootstrap_reserved_target_pid() != Some(libos_common::spawn_policy::NETWORKOS_PID)
            || !plan.iommu_bindings().is_empty()
            || plan.namespace_config().pid.raw() == abi::namespace::NAMESPACE_UNBOUND
        {
            return Err(InputPlanError::InvalidPlan);
        }
        Ok(())
    }
}

#[cfg(any(test, all(target_arch = "aarch64", target_os = "none")))]
fn append_display_binding_proposal_with(
    controller: &EndpointController,
    plan: &mut libos_common::namespace_plan::NamespaceProvisioningPlan,
) -> Result<InputPlanDisposition, endpoint_controller::Error> {
    // Preserve the existing CPU Display role when no PCI input was discovered.
    // This disposition supplies zero input/DMA authority and makes no absence,
    // activation or input-support claim for an unavailable control plane.
    let snapshot = controller.snapshot();
    if snapshot.discovered_inputs == 0
        && matches!(
            snapshot.state,
            State::AbiUnavailable | State::IommuRuntimeUnavailable | State::Quarantined
        )
    {
        if plan.bootstrap_reserved_target_pid() != Some(libos_common::spawn_policy::DISPLAYOS_PID)
            || !plan.iommu_bindings().is_empty()
            || plan.namespace_config().pid.raw() == abi::namespace::NAMESPACE_UNBOUND
        {
            return Err(endpoint_controller::Error::InvalidPlan);
        }
        return Ok(InputPlanDisposition::UnavailableBeforeDiscovery);
    }
    controller.append_display_plan(plan)?;
    Ok(if snapshot.state == State::NoPciInput {
        InputPlanDisposition::NoPciInput
    } else {
        InputPlanDisposition::BindingProposal
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use endpoint_controller::tests::ModelKernel;
    use libos_common::namespace_plan::NamespaceProvisioningPlan;

    #[test]
    fn next_wake_or_keeps_every_condition_and_idle_is_its_identity() {
        let stor = NextWake::event(abi::waitset::WAITSET_IPC_STOR);
        let life = NextWake::event(abi::waitset::WAITSET_EXECUTION_LIFECYCLE);
        assert_eq!(NextWake::IDLE.or(NextWake::IDLE), NextWake::IDLE);
        assert_eq!(stor.or(NextWake::IDLE), stor);
        assert_eq!(
            stor.or(life).events,
            abi::waitset::WAITSET_IPC_STOR | abi::waitset::WAITSET_EXECUTION_LIFECYCLE
        );
        let both = NextWake::NEXT_TICK.or(stor);
        assert!(both.tick && !both.now && both.events == abi::waitset::WAITSET_IPC_STOR);
        let now = NextWake::NOW.or(both);
        assert!(now.now && now.tick && now.events == abi::waitset::WAITSET_IPC_STOR);
        assert_eq!(both.or(NextWake::NOW), now);
    }

    #[test]
    fn activation_waiting_wake_is_idle_only_for_a_controller_that_never_activates() {
        for state in [
            State::AbiUnavailable,
            State::IommuRuntimeUnavailable,
            State::NoPciInput,
            State::UnsupportedTopology(1),
            State::Retired,
        ] {
            assert_eq!(activation_waiting_wake(state), NextWake::IDLE, "{state:?}");
        }
        // A quarantined controller still publishes its failure record once the
        // export mailbox is ready; preparation states finish in this process.
        for state in [
            State::Unstarted,
            State::Preparing,
            State::BindingsPrepared,
            State::Configuring,
            State::TransportPrepared,
            State::Quarantined,
        ] {
            assert_eq!(
                activation_waiting_wake(state),
                NextWake::NEXT_TICK,
                "{state:?}"
            );
        }
    }

    #[test]
    fn input_lifecycle_canonical_query_admits_mechanisms_and_rejects_missing_or_invalid_abi() {
        use abi::{bootinfo::ExoAbiHeaderV1, version as v};
        let mut words = [0u64; 16];
        let offset = core::mem::size_of::<ExoAbiHeaderV1>();
        let header = ExoAbiHeaderV1 {
            magic: v::EXO_ABI_MAGIC,
            abi_major: v::EXO_ABI_MAJOR,
            abi_minor: v::EXO_ABI_MINOR,
            header_len: (offset + 8) as u16,
            arch_id: v::EXO_ABI_ARCH_AARCH64,
            endian: v::EXO_ABI_ENDIAN_LE,
            ptr_width: v::EXO_ABI_PTR_WIDTH_64,
            callconv: v::EXO_ABI_CALLCONV_AAPCS64,
            feature_bits_len: 1,
            reserved0: 0,
            bootinfo_len: 0,
        };
        unsafe {
            core::ptr::write_unaligned(words.as_mut_ptr().cast::<ExoAbiHeaderV1>(), header);
            core::ptr::write_unaligned(
                words.as_mut_ptr().cast::<u8>().add(offset).cast::<u64>(),
                v::exo_abi_feature_word_for_arch(v::EXO_ABI_ARCH_AARCH64),
            );
        }
        assert!(input_lifecycle_abi_available(0, &words));
        assert!(!input_lifecycle_abi_available(-abi::errno::EIO, &words));
        for bit in [
            v::EXO_ABI_FEATURE_EVENTTX_PROJECTION_V1,
            v::EXO_ABI_FEATURE_EVENTTX_OBSERVE_V1,
        ] {
            let mut missing = words;
            unsafe {
                let p = missing.as_mut_ptr().cast::<u8>().add(offset).cast::<u64>();
                core::ptr::write_unaligned(p, core::ptr::read_unaligned(p) & !bit);
            }
            assert!(!input_lifecycle_abi_available(0, &missing));
        }
        for invalid in [
            ExoAbiHeaderV1 {
                arch_id: v::EXO_ABI_ARCH_X86_64,
                ..header
            },
            ExoAbiHeaderV1 {
                abi_minor: v::EXO_ABI_MINOR - 1,
                ..header
            },
            ExoAbiHeaderV1 {
                reserved0: 1,
                ..header
            },
            ExoAbiHeaderV1 {
                feature_bits_len: 2,
                ..header
            },
        ] {
            let mut bad = words;
            unsafe {
                core::ptr::write_unaligned(bad.as_mut_ptr().cast::<ExoAbiHeaderV1>(), invalid);
            }
            assert!(!input_lifecycle_abi_available(0, &bad));
        }
    }

    #[test]
    fn controller_production_plan_method_keeps_both_returned_binding_identities() {
        let controller = EndpointController::new();
        let mut kernel = ModelKernel::new(&[false, true, false, true]);
        controller.prepare(|r| kernel.invoke(r)).unwrap();
        controller
            .prepare_transport(|r| kernel.read_config(r))
            .unwrap();
        let mut plan = NamespaceProvisioningPlan::root();
        plan.select_bootstrap_reserved_target(libos_common::spawn_policy::DISPLAYOS_PID)
            .unwrap();
        assert_eq!(
            append_display_binding_proposal_with(&controller, &mut plan),
            Ok(InputPlanDisposition::BindingProposal)
        );
        assert_eq!(plan.iommu_bindings().len(), 2);
        assert_eq!(plan.iommu_bindings()[0].endpoint, 32);
        assert_eq!(plan.iommu_bindings()[1].endpoint, 48);
        assert_ne!(
            plan.iommu_bindings()[0].hardware_domain,
            plan.iommu_bindings()[1].hardware_domain
        );
        assert!(
            plan.iommu_bindings()
                .iter()
                .all(|g| g.controller_root.res_id == 0xf000_0001
                    && g.binding.res_id != g.controller_root.res_id
                    && g.purpose == abi::iommu_bootinfo::PURPOSE_INPUT)
        );
        assert!(plan.capabilities().is_empty());
        assert!(plan.optional_capabilities().is_empty());
        assert_eq!(controller.snapshot().bindings_retained, 2);
    }

    fn display_plan() -> NamespaceProvisioningPlan {
        let mut plan = NamespaceProvisioningPlan::root();
        plan.select_bootstrap_reserved_target(libos_common::spawn_policy::DISPLAYOS_PID)
            .unwrap();
        plan
    }

    #[test]
    fn unsupported_abi_preserves_cpu_role_without_adding_input_authority() {
        let controller = EndpointController::new();
        controller.mark_abi_unavailable().unwrap();
        let mut plan = display_plan();
        assert_eq!(
            append_display_binding_proposal_with(&controller, &mut plan),
            Ok(InputPlanDisposition::UnavailableBeforeDiscovery)
        );
        assert!(plan.iommu_bindings().is_empty());
        assert_eq!(controller.snapshot().attempted_commands, 0);
    }

    #[test]
    fn unavailable_iommu_runtime_preserves_cpu_role_without_input_authority() {
        let controller = EndpointController::new();
        let mut kernel = ModelKernel::without_runtime();
        assert_eq!(
            controller.prepare(|r| kernel.invoke(r)),
            Ok(State::IommuRuntimeUnavailable)
        );
        let snapshot = controller.snapshot();
        let mut plan = display_plan();
        let digest = libos_common::initial_image_registration::initial_image_plan_digest_v1(&plan);
        assert_eq!(
            append_display_binding_proposal_with(&controller, &mut plan),
            Ok(InputPlanDisposition::UnavailableBeforeDiscovery)
        );
        assert!(plan.iommu_bindings().is_empty());
        assert!(plan.capabilities().is_empty());
        assert_eq!(
            libos_common::initial_image_registration::initial_image_plan_digest_v1(&plan),
            digest
        );
        assert_eq!(controller.snapshot(), snapshot);
        assert_eq!(snapshot.discovered_inputs, 0);
        assert_eq!(kernel.calls.len(), 1);
    }

    #[test]
    fn display_readiness_for_unavailable_runtime_requires_no_firmware_iommu_endpoint() {
        use EndpointActivationReadiness::{Failed, Ready};
        use FirmwareIommuEndpoints::{Absent, PresentOrUnknown};
        let controller = EndpointController::new();
        let mut kernel = ModelKernel::without_runtime();
        controller.prepare(|r| kernel.invoke(r)).unwrap();
        let snapshot = controller.snapshot();
        assert_eq!(snapshot.state, State::IommuRuntimeUnavailable);
        assert_eq!(
            controller_display_readiness(&snapshot, || Absent),
            Some(Ready)
        );
        assert_eq!(
            controller_display_readiness(&snapshot, || PresentOrUnknown),
            Some(Failed)
        );
        let mut discovered = snapshot;
        discovered.discovered_inputs = 1;
        assert_eq!(
            controller_display_readiness(&discovered, || Absent),
            Some(Failed)
        );

        let abi_unavailable = EndpointController::new();
        abi_unavailable.mark_abi_unavailable().unwrap();
        let none = EndpointController::new();
        let mut none_kernel = ModelKernel::new(&[]);
        none.prepare(|r| none_kernel.invoke(r)).unwrap();
        let quarantined = EndpointController::new();
        let mut quarantined_kernel = ModelKernel::new(&[true, true]);
        let _ = quarantined.prepare(|r| {
            let mut outcome = quarantined_kernel.invoke(r);
            outcome.status = -abi::errno::EIO;
            outcome
        });
        let bound = EndpointController::new();
        let mut bound_kernel = ModelKernel::new(&[true, true]);
        bound.prepare(|r| bound_kernel.invoke(r)).unwrap();
        for (controller, expected) in [
            (&abi_unavailable, Some(Ready)),
            (&none, Some(Ready)),
            (&quarantined, Some(Failed)),
            (&bound, None),
            (&EndpointController::new(), None),
        ] {
            assert_eq!(
                controller_display_readiness(&controller.snapshot(), || {
                    panic!("firmware metadata is read only for an unavailable Runtime")
                }),
                expected
            );
        }
        assert_eq!(quarantined.snapshot().state, State::Quarantined);
    }

    #[test]
    fn activation_readiness_follows_the_steps_and_the_commit_only() {
        use EndpointActivationReadiness::{Failed, Pending, Ready};
        // Running steps, or finished steps whose commit is not held yet.
        assert_eq!(activation_readiness(false, None, false, false), Pending);
        assert_eq!(activation_readiness(false, Some(0), true, false), Pending);
        assert_eq!(activation_readiness(false, Some(0), false, true), Pending);
        // The committed activation is ready whether or not its steps reported
        // an outcome yet; nothing else can make it ready.
        assert_eq!(activation_readiness(false, Some(0), true, true), Ready);
        assert_eq!(activation_readiness(false, None, true, true), Ready);
        // A failed step, or a failed mapping of the command pages, is final
        // even when the Kernel holds a commit.
        for status in [-abi::errno::EIO as i64, -abi::errno::EBUSY as i64, 1] {
            assert_eq!(
                activation_readiness(false, Some(status), true, true),
                Failed
            );
        }
        assert_eq!(activation_readiness(true, None, false, false), Failed);
        assert_eq!(activation_readiness(true, Some(0), true, true), Failed);
    }

    #[test]
    fn unknown_before_discovery_is_unavailable_without_mutating_existing_cpu_plan() {
        let controller = EndpointController::new();
        let mut kernel = ModelKernel::new(&[true, true]);
        let _ = controller.prepare(|r| {
            let mut outcome = kernel.invoke(r);
            outcome.status = -abi::errno::EIO;
            outcome
        });
        let snapshot = controller.snapshot();
        let mut plan = display_plan();
        let digest = libos_common::initial_image_registration::initial_image_plan_digest_v1(&plan);
        assert_eq!(
            append_display_binding_proposal_with(&controller, &mut plan),
            Ok(InputPlanDisposition::UnavailableBeforeDiscovery)
        );
        assert!(plan.iommu_bindings().is_empty());
        assert_eq!(controller.snapshot(), snapshot);
        assert_eq!(
            libos_common::initial_image_registration::initial_image_plan_digest_v1(&plan),
            digest
        );
    }

    #[test]
    fn detected_input_with_unknown_binding_never_becomes_an_empty_successful_proposal() {
        let controller = EndpointController::new();
        let mut kernel = ModelKernel::new(&[true, true]);
        let _ = controller.prepare(|r| {
            let mut outcome = kernel.invoke(r);
            if r.operation == abi::iommu_control::ATTACH {
                outcome.status = -abi::errno::EIO;
            }
            outcome
        });
        let mut plan = display_plan();
        assert_eq!(
            append_display_binding_proposal_with(&controller, &mut plan),
            Err(endpoint_controller::Error::NotReady)
        );
        assert!(plan.iommu_bindings().is_empty());
        assert_eq!(controller.snapshot().discovered_inputs, 2);
    }
}

pub(crate) fn run() {
    #[cfg(any(test, all(target_arch = "aarch64", target_os = "none")))]
    if ENDPOINT_CONTROLLER.snapshot().state != State::Unstarted {
        return;
    }
    #[cfg(all(target_arch = "aarch64", target_os = "none"))]
    {
        use abi::iommu_control as wire;
        let mut abi_words = [0u64; 16];
        let query = unsafe {
            kagiroi_rt::sys::raw_syscall3(
                abi::syscall::SYS_EXO_ABI_QUERY,
                abi_words.as_mut_ptr() as usize,
                core::mem::size_of_val(&abi_words),
                0,
            )
        };
        let header = unsafe {
            core::ptr::read_unaligned(abi_words.as_ptr().cast::<abi::bootinfo::ExoAbiHeaderV1>())
        };
        let offset = core::mem::size_of::<abi::bootinfo::ExoAbiHeaderV1>();
        let features = unsafe {
            core::ptr::read_unaligned(abi_words.as_ptr().cast::<u8>().add(offset).cast::<u64>())
        };
        let required = abi::version::EXO_ABI_FEATURE_IOMMU_CONTROL_V2
            | abi::version::EXO_ABI_FEATURE_BOUND_DMA_REGISTRATION_V2;
        if query != 0
            || header.magic != abi::version::EXO_ABI_MAGIC
            || header.abi_major != abi::version::EXO_ABI_MAJOR
            || header.abi_minor < abi::version::EXO_ABI_MINOR
            || header.endian != abi::version::EXO_ABI_ENDIAN_LE
            || header.ptr_width != abi::version::EXO_ABI_PTR_WIDTH_64
            || header.callconv != abi::version::EXO_ABI_CALLCONV_AAPCS64
            || header.arch_id != abi::version::EXO_ABI_ARCH_AARCH64
            || header.feature_bits_len != 1
            || header.header_len as usize != offset + 8
            || features & required != required
        {
            let _ = ENDPOINT_CONTROLLER.mark_abi_unavailable();
            return;
        }
        let result = ENDPOINT_CONTROLLER.prepare(|request| {
            let mut reply = wire::Reply::default();
            let status = unsafe {
                kagiroi_rt::sys::raw_syscall3(
                    abi::syscall::SYS_EXO_IOMMU_CONTROL_V2,
                    request as *const wire::Request as usize,
                    &mut reply as *mut wire::Reply as usize,
                    0,
                )
            };
            ControlOutcome { status, reply }
        });
        let result = match result {
            Ok(State::BindingsPrepared) => ENDPOINT_CONTROLLER.prepare_transport(|request| {
                let mut reply = wire::PciConfigReadV2 {
                    version: 0,
                    size: 0,
                    flags: 0,
                    endpoint: 0,
                    endpoint_resource: 0,
                    endpoint_generation: 0,
                    offset: 0,
                    value: 0,
                };
                let status = unsafe {
                    kagiroi_rt::sys::raw_syscall3(
                        abi::syscall::SYS_EXO_IOMMU_CONTROL_V2,
                        request as *const wire::Request as usize,
                        &mut reply as *mut wire::PciConfigReadV2 as usize,
                        0,
                    )
                };
                ConfigOutcome { status, reply }
            }),
            other => other,
        };
        let result = match result {
            Ok(State::TransportPrepared) => ENDPOINT_CONTROLLER
                .prepare_graphics_with(&GRAPHICS_CONTROLLER, &mut graphics_controller::Native)
                .map(|()| State::TransportPrepared),
            other => other,
        };
        let result = match result {
            Ok(State::TransportPrepared) => ENDPOINT_CONTROLLER
                .prepare_storage_with(&STORAGE_CONTROLLER, &mut graphics_controller::Native)
                .map(|()| State::TransportPrepared),
            other => other,
        };
        let result = match result {
            Ok(State::TransportPrepared) => ENDPOINT_CONTROLLER
                .prepare_network_with(&NETWORK_CONTROLLER, &mut graphics_controller::Native)
                .map(|()| State::TransportPrepared),
            other => other,
        };
        let result = match result {
            Ok(State::TransportPrepared) => ENDPOINT_CONTROLLER
                .prepare_activation_with(endpoint_activation::native)
                .map(|()| State::TransportPrepared),
            other => other,
        };
        let result = match result {
            Ok(State::TransportPrepared) => ENDPOINT_CONTROLLER
                .prepare_graphics_ram_with(&mut endpoint_ram::Native)
                .map(|()| State::TransportPrepared),
            other => other,
        };
        let result = match result {
            Ok(State::TransportPrepared) => ENDPOINT_CONTROLLER
                .prepare_peripheral_ram_with(
                    endpoint_controller::Peripheral::Block,
                    &mut endpoint_ram::Native,
                )
                .and_then(|()| {
                    ENDPOINT_CONTROLLER.prepare_peripheral_ram_with(
                        endpoint_controller::Peripheral::Network,
                        &mut endpoint_ram::Native,
                    )
                })
                .map(|()| State::TransportPrepared),
            other => other,
        };
        let result = match result {
            Ok(State::TransportPrepared) => ENDPOINT_CONTROLLER
                .prepare_ram_with(&mut endpoint_ram::Native)
                .map(|_| State::TransportPrepared),
            other => other,
        };
        // Device MMIO and the queues are prepared once, by the activation
        // steps through the receiver's own leases (`endpoint_witness`). The Root
        // takes no direct device access here.
        // Early bootstrap diagnostic only: no artifact transport/live witness
        // is available here, and this snapshot is not an activation receipt.
        crate::serial::serial_println!(
            "[ORCH][IOMMU] input binding preparation={:?} retained={:?} acceptance_eligible=false release_proof=false",
            result,
            ENDPOINT_CONTROLLER.snapshot()
        );
    }
    #[cfg(test)]
    {
        let _ = ENDPOINT_CONTROLLER.mark_abi_unavailable();
    }
}

#[cfg(feature = "mac-graphics-interaction12")]
pub(crate) fn retirement_config() -> Option<libos_common::control_retirement_transport::Config> {
    INPUT_LIFECYCLE_OWNER.lock().clone()?.retirement_config()
}
#[cfg(feature = "mac-graphics-interaction12")]
pub(crate) fn retirement_drain() -> Option<libos_common::control_retirement_transport::DrainStart> {
    INPUT_LIFECYCLE_OWNER.lock().clone()?.retirement_drain()
}
