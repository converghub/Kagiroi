// Canonical PCI input uses the actual parent projection and two dedicated
// Binding-backed registrations. No old MMIO cap-index interpretation here.
#[path = "bound_input_contract.rs"]
mod bound_input_contract;
use bound_input_contract::{BoundInputPreparationV1, checked_bound_pair, checked_bound_roles};
use libos_common::input_target_window::PreparationFrontierV1 as PreparationFrontier;

static BOUND_INIT_STATE: BoundInputPreparationV1 = BoundInputPreparationV1::new();

#[path = "bound_input_retirement.rs"]
mod bound_input_retirement;
use bound_input_retirement::{
    BoundInputDmaOwnerV1, BoundInputRetirementReportV1, BoundInputRetirementV1,
    BoundInputShutdownV1, BoundInputStopObservationV1,
};
static BOUND_RETIREMENT: BoundInputRetirementV1 = BoundInputRetirementV1::new();
static BOUND_DMA_GATES: [libos_common::dma::EndpointDmaDeviceGate; 2] =
    [const { libos_common::dma::EndpointDmaDeviceGate::new() }; 2];
#[path = "bound_input_irq.rs"]
mod bound_input_irq;
static BOUND_IRQS: [bound_input_irq::BoundInputIrqV1; 3] =
    [const { bound_input_irq::BoundInputIrqV1::new() }; 3];
static BOUND_IRQ_COUNT: AtomicUsize = AtomicUsize::new(0);
static BOUND_GRAPHICS_IRQ_ENTRY: Mutex<Option<abi::pci_irq::Entry>> = Mutex::new(None);
static BOUND_GRAPHICS_IRQ_BORROW: bound_input_irq::BoundGraphicsIrqBorrowV1 =
    bound_input_irq::BoundGraphicsIrqBorrowV1::new();
// Only the Mac graphics DiagnosticsOS opens an observer session; other
// builds serve none (`bound_input_no_observer.rs`).
#[cfg(feature = "mac-graphics-workload")]
#[path = "bound_input_evidence.rs"]
mod bound_input_evidence;
#[cfg(not(feature = "mac-graphics-workload"))]
#[path = "bound_input_no_observer.rs"]
mod bound_input_evidence;

#[cfg(all(
    target_arch = "aarch64",
    target_os = "none",
    not(any(feature = "mac-graphics-workload", feature = "gio-proxy-diagnostic"))
))]
#[path = "root_graphics_observation.rs"]
pub(crate) mod root_graphics_observation;

#[derive(Clone, Copy)]
struct BoundInputIrqDeviceV1 {
    slot: usize,
    isr: *const u8,
}

#[derive(Clone, Copy)]
struct BoundInputPages {
    entry: abi::iommu_bootinfo::InputTransportEntryV2,
    descriptor: abi::endpoint_mmio::Descriptor,
    pages: [Capability; VRING_PAGES],
    dma_cap: Capability,
    region_id: u32,
    base_phys: u64,
    irq_slot: usize,
}

#[derive(Clone, Copy)]
enum BoundInputQueuePhaseV1 {
    CpuMapPending,
    QueueSetupPending,
    Prepared,
    EnablePending,
    Running,
    StopPending,
    Quiesced,
}

// Retain the exact failed device even when setup never returns an InputRuntime.
// No Drop/reset/re-registration is inferred from this process-local metadata.
#[derive(Clone, Copy)]
struct BoundInputQueueAttemptV1 {
    input: BoundInputPages,
    phase: BoundInputQueuePhaseV1,
    stop_receipt: InputDeviceStopReceiptV1,
}

static BOUND_QUEUE_ATTEMPTS: Mutex<[Option<BoundInputQueueAttemptV1>; 2]> = Mutex::new([None; 2]);

fn record_bound_phase(index: usize, phase: BoundInputQueuePhaseV1) {
    if let Some(attempt) = BOUND_QUEUE_ATTEMPTS.lock()[index].as_mut() {
        attempt.phase = phase;
    }
}

fn init_bound_input(boot: &BootInfo) -> Result<bool, &'static str> {
    if BOUND_INIT_STATE.attempted() {
        return Err("bound_input_preparation_already_attempted");
    }
    let pid = kagiroi_rt::process::getpid().map_err(|_| "bound_input_self_pid_unavailable")?;
    let namespace = kagiroi_compat_rt::exo_namespace_query(0)
        .map_err(|_| "bound_input_self_namespace_unavailable")?
        .pid
        .raw();
    let Some(view) = boot
        .input_transports_for_target(pid, namespace)
        .map_err(|_| "bound_input_record_invalid")?
    else {
        return Ok(false);
    };
    BOUND_INIT_STATE.begin()?;
    let result = prepare_bound_input(boot, pid, namespace, &view);
    if let Some(failure) = BOUND_INIT_STATE.finish(result.is_ok()) {
        bound_input_evidence::preparation_failed(failure);
    }
    match result {
        Ok(()) => Ok(true),
        Err(reason) => Err(reason),
    }
}

fn prepare_bound_input(
    boot: &BootInfo,
    pid: u32,
    namespace: u32,
    view: &abi::iommu_bootinfo::InputTransportsViewV2<'_>,
) -> Result<(), &'static str> {
    BOUND_INIT_STATE.enter(PreparationFrontier::Lifecycle, 2, 0)?;
    if view.header.entry_count != 2 {
        return Err("bound_input_exact_pair_required");
    }
    let lifecycle = boot
        .input_lifecycle_for_target(pid, namespace)
        .map_err(|_| "bound_input_lifecycle_record_invalid")?
        .ok_or("bound_input_lifecycle_record_missing")?;
    INPUT_LIFECYCLE
        .arm_with(lifecycle, libos_common::eventtx::event_observe)
        .map_err(|error| {
            BOUND_INIT_STATE.note_libos_failure(error);
            "bound_input_lifecycle_baseline_unavailable"
        })?;
    BOUND_INIT_STATE.enter(PreparationFrontier::EvidenceMapping, 2, 0)?;
    bound_input_evidence::initialize(boot, pid, lifecycle)?;
    BOUND_INIT_STATE.enter(PreparationFrontier::Descriptor, 2, 0)?;
    let mut entries = Vec::new();
    let mut descriptors = Vec::new();
    entries
        .try_reserve_exact(2)
        .map_err(|_| "bound_input_storage_unavailable")?;
    descriptors
        .try_reserve_exact(2)
        .map_err(|_| "bound_input_storage_unavailable")?;
    for (slot, expected) in view.iter().enumerate() {
        BOUND_INIT_STATE.enter(
            PreparationFrontier::Descriptor,
            slot,
            expected.endpoint_resource,
        )?;
        let (entry, descriptor) = boot
            .input_transport_descriptor_for_target(pid, namespace, expected.endpoint)
            .map_err(|_| "bound_input_actual_descriptor_unavailable")?;
        if entry != expected {
            return Err("bound_input_proposal_changed");
        }
        entries.push(entry);
        descriptors.push(descriptor);
    }
    BOUND_INIT_STATE.enter(PreparationFrontier::Descriptor, 2, 0)?;
    checked_bound_pair(&entries, &descriptors)?;
    // Transport/purpose/actual descriptor validation above remains INPUT-specific.
    // The shared bus-master gate receives only the checked endpoint identity.
    let identities: [Option<libos_common::dma::EndpointDmaIdentityV1>; 2] =
        core::array::from_fn(|slot| {
            let entry = entries[slot];
            libos_common::dma::EndpointDmaIdentityV1::new(
                entry.binding,
                entry.endpoint,
                entry.endpoint_resource,
                entry.endpoint_incarnation,
            )
        });
    let [Some(first_identity), Some(second_identity)] = identities else {
        return Err("bound_input_endpoint_identity_invalid");
    };
    let identities = [first_identity, second_identity];
    BOUND_INIT_STATE.enter(PreparationFrontier::IrqGrant, 2, 0)?;
    let irq_grants = boot
        .pci_irq_grants_for_target(pid)
        .map_err(|_| "bound_input_irq_grant_invalid")?
        .ok_or("bound_input_irq_grant_missing")?;
    let graphics = boot
        .graphics_transport_for_target(pid, namespace)
        .map_err(|_| "bound_input_graphics_cohort_invalid")?;
    if irq_grants.header.count != 2 + u16::from(graphics.is_some()) {
        return Err("bound_input_exact_irq_cohort_required");
    }
    // Validate every member before binding any line. The INPUT gate keeps its
    // strict136/parser/descriptor checks; the GPU member has its own16 contract.
    if !irq_grants.iter().all(|irq| {
        irq.vendor_id == 0x1af4
            && ((irq.device_id == 0x1052
                && entries.iter().any(|entry| entry.endpoint == irq.endpoint))
                || (irq.device_id == 0x1050
                    && graphics
                        .as_ref()
                        .is_some_and(|graphics| graphics.entry.endpoint == irq.endpoint)))
    }) {
        return Err("bound_input_foreign_irq_cohort_member");
    }
    #[cfg(all(
        target_arch = "aarch64",
        target_os = "none",
        not(any(feature = "mac-graphics-workload", feature = "gio-proxy-diagnostic"))
    ))]
    if let Some(graphics) = graphics.as_ref() {
        root_graphics_observation::bind(boot, pid, graphics.entry);
    }
    let mut irq_entries = [abi::pci_irq::Entry::default(); 2];
    let mut irq_slots = [0usize; 2];
    let graphics_irq = graphics.as_ref().map(|graphics| {
        irq_grants
            .iter()
            .find(|irq| irq.endpoint == graphics.entry.endpoint)
            .expect("validated exact IRQ cohort contains GPU")
    });
    *BOUND_GRAPHICS_IRQ_ENTRY.lock() = graphics_irq;
    for slot in 0..2 {
        irq_entries[slot] = irq_grants
            .iter()
            .find(|irq| irq.endpoint == entries[slot].endpoint)
            .ok_or("bound_input_irq_endpoint_missing")?;
        BOUND_INIT_STATE.enter(
            PreparationFrontier::IrqBind,
            slot,
            irq_entries[slot].capability.res_id,
        )?;
        if slot == 1 && irq_entries[0].intid == irq_entries[1].intid {
            if !BOUND_IRQS[0].matches_line(&irq_entries[1]) {
                return Err("bound_input_shared_irq_scope_changed");
            }
            irq_slots[slot] = 0;
        } else {
            let line = BOUND_IRQ_COUNT.fetch_add(1, Ordering::AcqRel);
            if line >= BOUND_IRQS.len() {
                return Err("bound_input_irq_owner_capacity");
            }
            irq_slots[slot] = line;
            BOUND_IRQS[line].bind(irq_entries[slot], pid)?;
        }
    }
    // Bind every cohort line before enabling either INPUT endpoint. GPU init
    // later borrows this live owner, never a copied initial baseline.
    if let Some(irq) = graphics_irq {
        if let Some(line) = (0..BOUND_IRQ_COUNT.load(Ordering::Acquire))
            .find(|line| BOUND_IRQS[*line].matches_line(&irq))
        {
            BOUND_IRQS[line].observe_current()?;
        } else {
            let line = BOUND_IRQ_COUNT.fetch_add(1, Ordering::AcqRel);
            if line >= BOUND_IRQS.len() {
                return Err("bound_graphics_irq_owner_capacity");
            }
            BOUND_IRQS[line].bind(irq, pid)?;
        }
    }
    BOUND_INIT_STATE.enter(PreparationFrontier::DmaLease, 2, 0)?;
    let mut pages = Vec::new();
    pages
        .try_reserve_exact(2)
        .map_err(|_| "bound_input_storage_unavailable")?;
    {
        let mut runtimes = RUNTIME.lock();
        if !runtimes.is_empty() {
            return Err("bound_input_runtime_owner_occupied");
        }
        runtimes
            .try_reserve_exact(2)
            .map_err(|_| "bound_input_runtime_storage_unavailable")?;
    }
    let lease = unsafe { lease_boot_dma_role(boot, DmaCapabilityRoleV1::InputVring) }
        .map_err(|_| "bound_input_role_unavailable")?;
    let leases = lease
        .split_input_queues()
        .map_err(|_| "bound_input_role_partition_invalid")?;
    // The primary manager is installed before registration. It remains resident
    // through syscall failure/unwind and retains the successful sibling prefix.
    let mut manager_slot = INPUT_DMA_MANAGER.lock();
    if manager_slot.is_some() {
        return Err("bound_input_registration_owner_occupied");
    }
    *manager_slot = Some(DmaManager::new());
    let manager = manager_slot.as_mut().expect("installed registration owner");
    for (index, lease) in leases.into_iter().enumerate() {
        BOUND_INIT_STATE.enter(
            PreparationFrontier::DmaLease,
            index,
            entries[index].binding.res_id,
        )?;
        let lease = lease
            .with_iommu_binding(entries[index].binding)
            .map_err(|_| "bound_input_binding_invalid")?;
        let caps = lease
            .page_caps()
            .map_err(|_| "bound_input_pages_unavailable")?;
        let exact: [Capability; VRING_PAGES] = caps
            .try_into()
            .map_err(|_| "bound_input_four_pages_required")?;
        BOUND_INIT_STATE.enter(
            PreparationFrontier::DmaRegistration,
            index,
            entries[index].binding.res_id,
        )?;
        let region = manager.register_region(lease).map_err(|error| {
            crate::serial_println!("[VINPUT] slot={} registration={:?}", index, error);
            BOUND_INIT_STATE.note_libos_failure(error);
            "bound_input_registration_failed_retained"
        })?;
        BOUND_INIT_STATE.enter(
            PreparationFrontier::DmaGate,
            index,
            region.capability().res_id,
        )?;
        if region.page_count() != VRING_PAGES as u64 {
            return Err("bound_input_registration_shape_retained");
        }
        BOUND_DMA_GATES[index]
            .prepare(
                *region.capability(),
                pid,
                namespace,
                identities[index],
                descriptors[index].address_space_incarnation,
                irq_entries[index],
                BOUND_IRQS[irq_slots[index]]
                    .baseline()
                    .ok_or("bound_input_irq_baseline_missing")?,
            )
            .map_err(|_| "bound_input_gate_owner_invalid_retained")?;
        pages.push(BoundInputPages {
            entry: entries[index],
            descriptor: descriptors[index],
            pages: exact,
            dma_cap: *region.capability(),
            region_id: region.id(),
            base_phys: region.phys_pfn() << 12,
            irq_slot: irq_slots[index],
        });
    }
    drop(manager_slot);
    for (index, input) in pages.into_iter().enumerate() {
        let runtime = prepare_bound_runtime(index, input)?;
        RUNTIME.lock().push(runtime); // capacity was reserved before effects
    }
    // Both complete runtime/registration owners are resident before queue enable.
    let mut runtimes = RUNTIME.lock();
    BOUND_INIT_STATE.enter(PreparationFrontier::QueueSetup, 2, 0)?;
    checked_bound_roles([
        (
            runtimes[0].has_key,
            runtimes[0].has_abs,
            runtimes[0].has_rel,
        ),
        (
            runtimes[1].has_key,
            runtimes[1].has_abs,
            runtimes[1].has_rel,
        ),
    ])?;
    let attempts = *BOUND_QUEUE_ATTEMPTS.lock();
    let owners = [0, 1].map(|slot| {
        let input = attempts[slot].expect("two retained runtime owners").input;
        BoundInputDmaOwnerV1 {
            region_id: input.region_id,
            capability: input.dma_cap,
        }
    });
    BOUND_RETIREMENT
        .arm(owners)
        .map_err(|_| "bound_input_retirement_owner_unavailable")?;
    for index in 0..runtimes.len() {
        BOUND_INIT_STATE.enter(
            PreparationFrontier::QueueEnable,
            index,
            owners[index].capability.res_id,
        )?;
        record_bound_phase(index, BoundInputQueuePhaseV1::EnablePending);
        let common = runtimes[index].common;
        let failure = if !enable_queue_exact(common) {
            Some(("queue_enable_readback", 0))
        } else if let Err(status) = BOUND_DMA_GATES[index].enable() {
            Some(("bus_master_enable", status))
        } else if runtimes[index].queue_notify().is_err() {
            Some(("queue_notify", 0))
        } else {
            None
        };
        if let Some((operation, status)) = failure {
            crate::serial_println!(
                "[VINPUT] slot={} operation={} status={}",
                index,
                operation,
                status
            );
            for runtime in runtimes.iter_mut() {
                runtime.lifecycle = InputDeviceLifecycleV1::StopIndeterminate;
                record_bound_phase(runtime.dev_idx, BoundInputQueuePhaseV1::StopPending);
                runtime.stop_receipt = reset_pci_device_exact(runtime.common);
                let known_off = runtime.stop_receipt.complete()
                    && BOUND_DMA_GATES[runtime.dev_idx]
                        .stop_after_reset(true)
                        .is_ok();
                if known_off {
                    runtime.lifecycle = InputDeviceLifecycleV1::Quiesced;
                }
                if let Some(attempt) = BOUND_QUEUE_ATTEMPTS.lock()[runtime.dev_idx].as_mut() {
                    attempt.stop_receipt = runtime.stop_receipt;
                    if known_off {
                        attempt.phase = BoundInputQueuePhaseV1::Quiesced;
                    }
                }
            }
            return Err("bound_input_enable_or_notify_failed_retained");
        }
        runtimes[index].lifecycle = InputDeviceLifecycleV1::Running;
        record_bound_phase(index, BoundInputQueuePhaseV1::Running);
    }
    assign_primary_devices(&mut runtimes);
    let mut evidence_devices = [libos_common::input_target_window::Device::default(); 2];
    for slot in 0..2 {
        let runtime = &runtimes[slot];
        BOUND_INIT_STATE.enter(
            PreparationFrontier::ReadyObservation,
            slot,
            owners[slot].capability.res_id,
        )?;
        invalidate_used_header(runtime);
        device_rmb();
        let used = unsafe { u16::from_le(ptr::read_volatile(addr_of!((*runtime.used_uva).idx))) };
        if used != runtime.last_used_idx || used != 0 {
            return Err("bound_input_ready_used_not_empty");
        }
        evidence_devices[slot] = libos_common::input_target_window::Device {
            dma: BOUND_DMA_GATES[slot]
                .observation()
                .ok_or("bound_input_ready_dma_missing")?,
            irq: BOUND_IRQS[runtime
                .bound_irq
                .ok_or("bound_input_ready_irq_missing")?
                .slot]
                .observe_current()?,
            queue_size: runtime.queue_size,
            used_baseline: used,
            role: if runtime.keyboard_primary {
                1
            } else if runtime.pointer_primary {
                2
            } else {
                return Err("bound_input_ready_role_missing");
            },
        };
    }
    BOUND_INIT_STATE.enter(PreparationFrontier::ReadyValidation, 2, 0)?;
    bound_input_evidence::canonical_ready(evidence_devices)?;
    keyboard::set_virtio_keyboard_present(runtimes.iter().any(|r| r.keyboard_primary));
    log_init_details(&runtimes);
    INPUT_DEV_COUNT.store(runtimes.len() as u32, Ordering::Release);
    INIT_DONE.store(true, Ordering::Release);
    INIT_RETRY_AT_MS.store(0, Ordering::Release);
    INIT_RETRY_COUNT.store(0, Ordering::Release);
    log_once_init("bound_input_ready"); // diagnostic only; no live acceptance
    Ok(())
}

fn prepare_bound_runtime(
    index: usize,
    input: BoundInputPages,
) -> Result<InputRuntime, &'static str> {
    BOUND_INIT_STATE.enter(PreparationFrontier::CpuMap, index, input.dma_cap.res_id)?;
    if !input.entry.matches_descriptor(&input.descriptor) {
        return Err("bound_input_descriptor_changed");
    }
    let base =
        usize::try_from(input.entry.virtual_start).map_err(|_| "bound_input_va_unrepresentable")?;
    let address = |offset: u32| {
        base.checked_add(offset as usize)
            .ok_or("bound_input_offset_overflow")
    };
    let common = address(input.entry.common_offset)? as *mut VirtioPciCommonCfg;
    let device_cfg = Some(address(input.entry.device_offset)? as *mut u8);
    let notify_base = address(input.entry.notify_offset)? as *mut u8;
    let base_uva = index
        .checked_mul(VRING_UVA_STRIDE)
        .and_then(|n| VRING_UVA_BASE.checked_add(n))
        .ok_or("bound_input_ring_va_invalid")?;
    {
        let mut attempts = BOUND_QUEUE_ATTEMPTS.lock();
        if attempts[index].is_some() {
            return Err("bound_input_queue_attempt_occupied");
        }
        attempts[index] = Some(BoundInputQueueAttemptV1 {
            input,
            phase: BoundInputQueuePhaseV1::CpuMapPending,
            stop_receipt: InputDeviceStopReceiptV1::default(),
        });
    }
    let result = crate::syscall::sys_exo_map_caps(
        input.pages.as_ptr() as usize,
        VRING_PAGES,
        base_uva,
        Perm::R | Perm::W | Perm::UC,
    );
    if result != 0 {
        BOUND_INIT_STATE.note_kernel_failure(result);
        return Err("bound_input_cpu_map_failed_retained");
    }
    unsafe {
        ptr::write_bytes(base_uva as *mut u8, 0, VRING_PAGES * 4096);
    }
    record_bound_phase(index, BoundInputQueuePhaseV1::QueueSetupPending);
    BOUND_INIT_STATE.enter(
        PreparationFrontier::DeviceFeatures,
        index,
        input.entry.endpoint_resource,
    )?;
    if read_device_features(common) & VIRTIO_F_ACCESS_PLATFORM == 0 {
        return Err("bound_input_access_platform_required_retained");
    }
    BOUND_INIT_STATE.enter(
        PreparationFrontier::QueueSetup,
        index,
        input.entry.endpoint_resource,
    )?;
    let qsz = setup_queue(common, input.base_phys, true);
    if qsz == 0 {
        return Err("bound_input_queue_setup_failed_retained");
    }
    let (desc_uva, avail_uva, used_uva, event_uva) = layout_vring(base_uva, qsz);
    init_queue_memory(
        base_uva,
        input.base_phys,
        desc_uva,
        avail_uva,
        event_uva,
        qsz,
    );
    device_wmb();
    let notify_off = unsafe {
        ptr::write_volatile(addr_of_mut!((*common).queue_select), 0);
        ptr::read_volatile(addr_of!((*common).queue_notify_off))
    };
    pci_notify_byte_offset_v1(
        notify_off,
        input.entry.notify_multiplier,
        input.entry.notify_len,
    )
    .map_err(|_| "bound_input_notify_invalid_retained")?;
    let probe = probe_device_cfg(device_cfg);
    let abs = read_abs_state(device_cfg, index);
    let last_used_idx = unsafe { u16::from_le(ptr::read_volatile(addr_of!((*used_uva).idx))) };
    let runtime = InputRuntime {
        dev_idx: index,
        common,
        bound_irq: Some(BoundInputIrqDeviceV1 {
            slot: input.irq_slot,
            isr: address(input.entry.isr_offset)? as *const u8,
        }),
        notify_base,
        notify_mult: input.entry.notify_multiplier,
        notify_off,
        notify_len: input.entry.notify_len,
        last_msc_scan: None,
        mmio_regs: core::ptr::null_mut(),
        use_mmio_notify: false,
        desc_uva,
        avail_uva,
        used_uva,
        event_uva,
        base_phys: input.base_phys,
        queue_size: qsz,
        last_used_idx,
        dma_cap: Some(input.dma_cap),
        abs,
        probe,
        cfg_ptr: device_cfg,
        cfg_probe_disabled: false,
        cfg_reprobe_attempted: false,
        has_key: probe.key_any,
        has_abs: probe.abs_any,
        has_rel: probe.rel_any,
        pointer_primary: false,
        keyboard_primary: false,
        pointer_mode: None,
        anomaly_count: 0,
        lifecycle: InputDeviceLifecycleV1::Quiesced,
        stop_receipt: InputDeviceStopReceiptV1::default(),
        disabled_reason: "",
        disabled_ms: 0,
        disabled_attempts: 0,
        disabled_until_ms: 0,
        dma_page_caps: input.pages,
    };
    flush_initial_queue_state(&runtime);
    record_bound_phase(index, BoundInputQueuePhaseV1::Prepared);
    Ok(runtime)
}

/// Child-owned stop/UNMAP only. Parent MMIO/Binding retirement is still pending.
static INPUT_LIFECYCLE: libos_common::input_lifecycle::ChildInputLifecycleV1 =
    libos_common::input_lifecycle::ChildInputLifecycleV1::new();

pub(crate) fn bound_input_process_exit_permitted() -> bool {
    bound_input_evidence::service();
    INPUT_LIFECYCLE
        .poll_completion_with(libos_common::eventtx::event_observe)
        .unwrap_or(false)
        && bound_input_evidence::exit_permitted()
}

/// The stop's preconditions, before any effect. False means that a stop may
/// begin; it says nothing about how that stop ends.
fn preparation_unresolved() -> bool {
    let graphics_irq_present = BOUND_GRAPHICS_IRQ_ENTRY.lock().is_some();
    if graphics_irq_present
        && !bound_input_contract::graphics_retirement_ready(
            graphics_irq_present,
            BOUND_GRAPHICS_IRQ_BORROW.retirement_permitted(),
            crate::drivers::virtio::gpu::local_retirement_complete(),
            crate::drivers::virtio::gpu::closed_output_evidence().map(|v| v.physical()),
        )
    {
        return true;
    }
    // A failure after both owners were armed still has a precise stop/retire
    // path. Earlier partial preparation remains unresolved and cannot replay.
    !BOUND_INIT_STATE.ready()
        && matches!(
            BOUND_RETIREMENT.snapshot().phase,
            bound_input_retirement::BoundInputRetirementPhaseV1::Unarmed
        )
}

/// Whether `shutdown_bound_input_exact` would refuse now, without any effect.
/// On the desktop it always would: the PCI GPU's interrupt is bound and no
/// closed output exists, so a caller must not give up its process for it.
pub(crate) fn shutdown_would_refuse() -> bool {
    BOUND_INIT_STATE.attempted() && preparation_unresolved()
}

pub(crate) fn shutdown_bound_input_exact() -> BoundInputShutdownV1 {
    if !BOUND_INIT_STATE.attempted() {
        return BoundInputShutdownV1::NotApplicable;
    }
    if preparation_unresolved() {
        return BoundInputShutdownV1::PreparationUnresolved;
    }
    match BOUND_RETIREMENT.snapshot().phase {
        bound_input_retirement::BoundInputRetirementPhaseV1::ParentRetirementPending => {
            return BoundInputShutdownV1::ParentRetirementPending;
        }
        bound_input_retirement::BoundInputRetirementPhaseV1::Armed => {}
        _ => {
            return BoundInputShutdownV1::Blocked(
                bound_input_retirement::BoundInputRetirementErrorV1::NotReady,
            );
        }
    }
    // The stop belongs to the driver, not to an observer session: a session
    // that never opened is closed here and holds nothing afterwards.
    bound_input_evidence::close_unobserved();
    INIT_DONE.store(false, Ordering::Release);
    {
        let mut runtimes = RUNTIME.lock();
        for runtime in runtimes.iter_mut() {
            runtime.lifecycle = InputDeviceLifecycleV1::StopIndeterminate;
        }
    }
    let result = BOUND_RETIREMENT.retire_with(
        |slot| {
            let input = match BOUND_QUEUE_ATTEMPTS.lock()[slot] {
                Some(attempt) => attempt.input,
                None => return BoundInputStopObservationV1::default(),
            };
            if !input.entry.matches_descriptor(&input.descriptor) {
                return BoundInputStopObservationV1::default();
            }
            record_bound_phase(slot, BoundInputQueuePhaseV1::StopPending);
            let common = (input.entry.virtual_start + u64::from(input.entry.common_offset))
                as *mut VirtioPciCommonCfg;
            let receipt = reset_pci_device_exact(common);
            let bus_master_off =
                receipt.complete() && BOUND_DMA_GATES[slot].stop_after_reset(true).is_ok();
            if let Some(attempt) = BOUND_QUEUE_ATTEMPTS.lock()[slot].as_mut() {
                attempt.stop_receipt = receipt;
                if receipt.complete() && bus_master_off {
                    attempt.phase = BoundInputQueuePhaseV1::Quiesced;
                }
            }
            if let Some(runtime) = RUNTIME.lock().get_mut(slot) {
                runtime.stop_receipt = receipt;
                if receipt.complete() && bus_master_off {
                    runtime.lifecycle = InputDeviceLifecycleV1::Quiesced;
                }
            }
            BoundInputStopObservationV1 {
                status_reset: receipt.status_reset_confirmed,
                queue_stopped: receipt.queue_quiesced,
                bus_master_off,
            }
        },
        || {
            let mut complete = true;
            for line in (0..BOUND_IRQ_COUNT.load(Ordering::Acquire)).rev() {
                complete &= BOUND_IRQS[line].retire().is_ok();
            }
            complete
                .then_some(())
                .ok_or(libos_common::Error::PermissionDenied)
        },
        |_slot, owner| {
            let mut manager_slot = INPUT_DMA_MANAGER.lock();
            let manager = manager_slot
                .as_mut()
                .ok_or(libos_common::Error::PermissionDenied)?;
            let region = manager
                .get(owner.region_id)
                .ok_or(libos_common::Error::PermissionDenied)?;
            if *region.capability() != owner.capability {
                return Err(libos_common::Error::PermissionDenied);
            }
            manager.unregister_region(owner.region_id)
        },
    );
    match result {
        Ok(()) => {
            if INPUT_LIFECYCLE
                .request_after_local_retirement_with(libos_common::eventtx::event_signal)
                .is_err()
            {
                return BoundInputShutdownV1::PreparationUnresolved;
            }
            BoundInputShutdownV1::ParentRetirementPending
        }
        Err(error) => BoundInputShutdownV1::Blocked(error),
    }
}

/// What the stop observed so far. Copies existing observations only; no
/// device, IRQ, DMA or lifecycle effect is issued. `None` when no bound input
/// was prepared.
pub(crate) fn bound_input_retirement_report() -> Option<BoundInputRetirementReportV1> {
    if !BOUND_INIT_STATE.attempted() {
        return None;
    }
    let parent = INPUT_LIFECYCLE
        .completion_evidence()
        .map(|(grant, _, _)| grant.grantor_pid);
    Some(
        BOUND_RETIREMENT
            .snapshot()
            .report(parent, BOUND_IRQ_COUNT.load(Ordering::Acquire) as u32),
    )
}

pub(crate) fn borrow_graphics_irq(
    endpoint: u32,
    pid: u32,
    isr: usize,
    used_idx: usize,
    queue_size: u16,
) -> Result<(abi::pci_irq::Entry, abi::pci_irq::LineObservation), &'static str> {
    if !BOUND_INIT_STATE.ready() {
        return Err("graphics_input_cohort_not_ready");
    }
    let entry = BOUND_GRAPHICS_IRQ_ENTRY
        .lock()
        .filter(|entry| entry.endpoint == endpoint)
        .ok_or("graphics_irq_grant_missing")?;
    let line = (0..BOUND_IRQ_COUNT.load(Ordering::Acquire))
        .find(|line| BOUND_IRQS[*line].matches_line(&entry))
        .ok_or("graphics_irq_owner_missing")?;
    let shared = BOUND_QUEUE_ATTEMPTS
        .lock()
        .iter()
        .flatten()
        .any(|attempt| attempt.input.irq_slot == line);
    let observation = BOUND_GRAPHICS_IRQ_BORROW.prepare(
        &BOUND_IRQS[line],
        entry,
        line,
        shared,
        isr,
        used_idx,
        queue_size,
    )?;
    if observation.owner_pid != pid {
        BOUND_IRQS[line].invalidate();
        return Err("graphics_irq_wrong_owner");
    }
    Ok((entry, observation))
}

pub(crate) fn reset_graphics_used(
    entry: abi::pci_irq::Entry,
    used_idx: usize,
    reset_and_zero: impl FnOnce() -> bool,
) -> Result<(), &'static str> {
    let line = BOUND_GRAPHICS_IRQ_BORROW
        .line()
        .ok_or("graphics_irq_not_borrowed")?;
    let owner = BOUND_IRQS.get(line).ok_or("graphics_irq_owner_missing")?;
    BOUND_GRAPHICS_IRQ_BORROW.reset_used_with(entry, owner, used_idx, reset_and_zero)
}

/// Require a fresh kernel observation. Only an effect-free busy reply is
/// retriable. observe_owner_with checks the entire borrow scope and lost.
pub(crate) fn confirm_graphics_irq() -> Result<(), &'static str> {
    for _ in 0..16 {
        match observe_graphics_irq(false) {
            Ok(_) => return Ok(()),
            Err(bound_input_irq::CONTROL_BUSY) => core::hint::spin_loop(),
            Err(e) => return Err(e),
        }
    }
    Err(bound_input_irq::CONTROL_BUSY)
}

pub(crate) fn release_graphics_irq_after_off(
    entry: abi::pci_irq::Entry,
) -> Result<(), &'static str> {
    let line = BOUND_GRAPHICS_IRQ_BORROW
        .line()
        .ok_or("graphics_irq_not_borrowed")?;
    let owner = BOUND_IRQS.get(line).ok_or("graphics_irq_owner_missing")?;
    BOUND_GRAPHICS_IRQ_BORROW.release_after_off(entry, true, owner)
}

/// Token-free observation through the actual borrowed IRQ owner; no bind,
/// rearm, retirement, BME or queue effect is introduced by this read.
pub(crate) fn observe_graphics_irq(
    released: bool,
) -> Result<abi::pci_irq::LineObservation, &'static str> {
    let line = BOUND_GRAPHICS_IRQ_BORROW
        .line()
        .ok_or("graphics_irq_not_borrowed")?;
    let owner = BOUND_IRQS.get(line).ok_or("graphics_irq_owner_missing")?;
    BOUND_GRAPHICS_IRQ_BORROW.observe_owner_with(owner, released, bound_input_irq::native_control)
}

/// Copy only the first failed predicate; no IRQ or device effect is performed.
pub(super) fn graphics_irq_failure_observation()
-> Option<libos_common::mac_graphics_frame::IrqFailureObservationV1> {
    BOUND_GRAPHICS_IRQ_BORROW.failure_observation()
}

/// DISPLAY events the graphics device has raised and this owner has cleared.
pub(crate) fn graphics_display_events() -> u32 {
    bound_input_irq::display_events()
}
pub(crate) fn configure_graphics_display(
    entry: abi::graphics_bootinfo::GraphicsTransportEntryV1,
    width: u32,
    height: u32,
    pitch: u32,
) -> Result<(), &'static str> {
    BOUND_GRAPHICS_IRQ_BORROW.configure_display_with(
        entry,
        [width, height, pitch],
        bound_input_irq::read_scalar_u8,
        bound_input_irq::read_scalar_u32,
    )
}

pub(crate) fn observe_graphics_frame_irq() -> Result<
    (
        abi::pci_irq::LineObservation,
        Option<libos_common::mac_graphics_frame::DisplayConfigurationReceiptV1>,
    ),
    &'static str,
> {
    let line = BOUND_GRAPHICS_IRQ_BORROW
        .line()
        .ok_or("graphics_irq_not_borrowed")?;
    let owner = BOUND_IRQS.get(line).ok_or("graphics_irq_owner_missing")?;
    BOUND_GRAPHICS_IRQ_BORROW.observe_owner_configuration_with(
        owner,
        false,
        bound_input_irq::native_control,
    )
}
