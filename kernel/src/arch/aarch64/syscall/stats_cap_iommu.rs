fn sys_exo_endpoint_dma_v1(input: u64, output: u64, reserved: u64) -> isize {
    use crate::iommu::authority::Error;
    use abi::{endpoint_dma as a, errno};
    if input == 0 || output == 0 || reserved != 0 {
        return -errno::EINVAL;
    }
    let mut bytes = [0; core::mem::size_of::<a::Request>()];
    if copy_bytes_from_user(input, &mut bytes).is_err() {
        return -errno::EINVAL;
    }
    let request = unsafe { core::ptr::read_unaligned(bytes.as_ptr().cast::<a::Request>()) };
    if !request.canonical() {
        return -errno::EINVAL;
    }
    let Some(pid) = crate::proc::current_pid() else {
        return -errno::EPERM;
    };
    let prepared = match crate::arch::aarch64::usermode::prepare_user_write_range(
        output,
        a::Observation::WIRE_BYTES,
    ) {
        Ok(v) => v,
        Err(()) => return -errno::EINVAL,
    };
    if prepared
        .copy_exact(&[0; a::Observation::WIRE_BYTES])
        .is_err()
    {
        return -errno::EINVAL;
    }
    match crate::iommu::authority::normal_device_control_v1(pid, request, |view| {
        prepared.copy_exact(&view.encode()).is_ok()
    }) {
        Ok(()) => 0,
        Err(Error::Invalid) => -errno::EINVAL,
        Err(Error::Permission) => -errno::EPERM,
        Err(Error::Unavailable) => -errno::ENOSYS,
        Err(Error::Capacity | Error::Busy) => -errno::EBUSY,
        Err(Error::HardwareUnknown | Error::HardwareRejected) => -errno::EIO,
    }
}

fn sys_exo_iommu_activation_device_v2(input: u64, output: u64, reserved: u64) -> isize {
    use crate::iommu::authority::Error;
    use abi::{errno, iommu_activation as a};
    if input == 0 || reserved != 0 {
        return -errno::EINVAL;
    }
    let mut raw = [0; core::mem::size_of::<a::DeviceRequest>()];
    if copy_bytes_from_user(input, &mut raw).is_err() {
        return -errno::EINVAL;
    }
    let request = unsafe { core::ptr::read_unaligned(raw.as_ptr().cast::<a::DeviceRequest>()) };
    if !request.canonical()
        || matches!(
            request.operation,
            a::DEVICE_OBSERVE | a::DEVICE_AUDIT_WINDOW
        ) != (output != 0)
    {
        return -errno::EINVAL;
    }
    let Some(pid) = crate::proc::current_pid() else {
        return -errno::EPERM;
    };
    let result = if request.operation == a::DEVICE_AUDIT_WINDOW {
        let prepared = match crate::arch::aarch64::usermode::prepare_user_write_range(
            output,
            a::DeniedAudit::WIRE_BYTES,
        ) {
            Ok(prepared) => prepared,
            Err(()) => return -errno::EINVAL,
        };
        if prepared
            .copy_exact(&[0; a::DeniedAudit::WIRE_BYTES])
            .is_err()
        {
            return -errno::EINVAL;
        }
        crate::iommu::authority::activation_device_audit_v2(pid, request, |data| {
            prepared.copy_exact(&data.encode()).is_ok()
        })
    } else if request.operation == a::DEVICE_OBSERVE {
        let prepared = match crate::arch::aarch64::usermode::prepare_user_write_range(
            output,
            a::DeviceObservation::WIRE_BYTES,
        ) {
            Ok(prepared) => prepared,
            Err(()) => return -errno::EINVAL,
        };
        if prepared
            .copy_exact(&[0; a::DeviceObservation::WIRE_BYTES])
            .is_err()
        {
            return -errno::EINVAL;
        }
        crate::iommu::authority::activation_device_observe_v2(pid, request, |reply| {
            prepared.copy_exact(&reply.encode()).is_ok()
        })
    } else {
        crate::iommu::authority::activation_device_control_v2(pid, request)
    };
    match result {
        Ok(()) => 0,
        Err(Error::Invalid) => -errno::EINVAL,
        Err(Error::Permission) => -errno::EPERM,
        Err(Error::Unavailable) => -errno::ENOSYS,
        Err(Error::Capacity | Error::Busy) => -errno::EBUSY,
        Err(Error::HardwareUnknown | Error::HardwareRejected) => -errno::EIO,
    }
}

fn sys_exo_iommu_activation_mapping_v2(input: u64, output: u64, reserved: u64) -> isize {
    use crate::iommu::authority::Error;
    use abi::{
        errno,
        iommu_activation::{MappingReply, MappingRequest},
    };
    use alloc::vec::Vec;
    if input == 0 || output == 0 || reserved != 0 {
        return -errno::EINVAL;
    }
    let mut raw = [0u8; core::mem::size_of::<MappingRequest>()];
    if copy_bytes_from_user(input, &mut raw).is_err() {
        return -errno::EINVAL;
    }
    let request = unsafe { core::ptr::read_unaligned(raw.as_ptr().cast::<MappingRequest>()) };
    if !request.canonical() {
        return -errno::EINVAL;
    }
    let Some(pid) = crate::proc::current_pid() else {
        return -errno::EPERM;
    };
    let count = request.page_count as usize;
    let mut pages = Vec::new();
    if pages.try_reserve_exact(count).is_err() {
        return -errno::EBUSY;
    }
    for ordinal in 0..count {
        let mut bytes = [0u8; core::mem::size_of::<crate::cap::Capability>()];
        let Some(address) = request
            .page_caps_ptr
            .checked_add((ordinal * bytes.len()) as u64)
        else {
            return -errno::EINVAL;
        };
        if copy_bytes_from_user(address, &mut bytes).is_err() {
            return -errno::EINVAL;
        }
        pages.push(unsafe {
            core::ptr::read_unaligned(bytes.as_ptr().cast::<crate::cap::Capability>())
        });
    }
    let prepared = match crate::arch::aarch64::usermode::prepare_user_write_range(
        output,
        MappingReply::WIRE_BYTES,
    ) {
        Ok(prepared) => prepared,
        Err(()) => return -errno::EINVAL,
    };
    if prepared
        .copy_exact(&[0u8; MappingReply::WIRE_BYTES])
        .is_err()
    {
        return -errno::EINVAL;
    }
    match crate::iommu::authority::activation_mapping_v2(pid, request, &pages, |reply| {
        prepared.copy_exact(&reply.encode()).is_ok()
    }) {
        Ok(()) => 0,
        Err(Error::Invalid) => -errno::EINVAL,
        Err(Error::Permission) => -errno::EPERM,
        Err(Error::Unavailable) => -errno::ENOSYS,
        Err(Error::Capacity | Error::Busy) => -errno::EBUSY,
        Err(Error::HardwareUnknown | Error::HardwareRejected) => -errno::EIO,
    }
}

fn sys_exo_iommu_activation_prepare_v2(input: u64, output: u64, reserved: u64) -> isize {
    use crate::iommu::authority::Error;
    use abi::errno;
    use abi::iommu_activation::{
        COMMIT, CommitReceipt, Evidence, OBSERVE_EVIDENCE, OBSERVE_REJECTIONS, RejectionAudit,
        Reply, Request,
    };
    if input == 0 || output == 0 || reserved != 0 {
        return -errno::EINVAL;
    }
    let mut bytes = [0u8; core::mem::size_of::<Request>()];
    if copy_bytes_from_user(input, &mut bytes).is_err() {
        return -errno::EINVAL;
    }
    let request = unsafe { core::ptr::read_unaligned(bytes.as_ptr().cast::<Request>()) };
    if !request.canonical() {
        return -errno::EINVAL;
    }
    let Some(pid) = crate::proc::current_pid() else {
        return -errno::EPERM;
    };
    let namespace = crate::namespace::binding_or_unbound(pid).pid;
    use abi::iommu_activation::{
        NormalDmaAudit, OBSERVE_NORMAL_DMA, RETIRE_COMMITTED, RetirementReceipt,
    };
    let normal = request.operation == OBSERVE_NORMAL_DMA;
    let commit = request.operation == COMMIT;
    let retire = request.operation == RETIRE_COMMITTED;
    let address = if commit || retire {
        let Some(identity) =
            crate::proc::execution_address_identity::proc_execution_address_identity_for_pid(pid)
        else {
            return -errno::EPERM;
        };
        let Some(pin) =
            crate::proc::execution_address_identity::pin_proc_execution_address_identity_exact(
                identity,
            )
        else {
            return -errno::EBUSY;
        };
        Some(pin)
    } else {
        None
    };
    let evidence = request.operation == OBSERVE_EVIDENCE;
    let rejections = request.operation == OBSERVE_REJECTIONS;
    let output_bytes = if retire {
        RetirementReceipt::WIRE_BYTES
    } else if normal {
        NormalDmaAudit::WIRE_BYTES
    } else if commit {
        CommitReceipt::WIRE_BYTES
    } else if rejections {
        RejectionAudit::WIRE_BYTES
    } else if evidence {
        Evidence::WIRE_BYTES
    } else {
        Reply::WIRE_BYTES
    };
    let prepared =
        match crate::arch::aarch64::usermode::prepare_user_write_range(output, output_bytes) {
            Ok(prepared) => prepared,
            Err(()) => return -errno::EINVAL,
        };
    if prepared
        .copy_exact(&[0u8; NormalDmaAudit::WIRE_BYTES][..output_bytes])
        .is_err()
    {
        return -errno::EINVAL;
    }
    let Some(captured) =
        crate::cap::table::IommuCapControlV2::capture_activation(pid, namespace, &request)
    else {
        return -errno::EPERM;
    };
    if crate::namespace::binding_or_unbound(pid).pid != namespace {
        return -errno::EPERM;
    }
    let result = if retire {
        crate::iommu::authority::activation_retire_committed_v2(
            pid,
            request,
            captured,
            address.expect("retirement address pin"),
            |data| prepared.copy_exact(&data.encode()).is_ok(),
        )
    } else if normal {
        crate::iommu::authority::normal_dma_audit_v2(pid, request, captured, |data| {
            prepared.copy_exact(&data.encode()).is_ok()
        })
    } else if commit {
        crate::iommu::authority::activation_commit_v2(
            pid,
            request,
            captured,
            address.expect("commit address pin"),
            |data| prepared.copy_exact(&data.encode()).is_ok(),
        )
    } else if rejections {
        crate::iommu::authority::activation_rejections_v2(pid, request, captured, |data| {
            prepared.copy_exact(&data.encode()).is_ok()
        })
    } else if evidence {
        crate::iommu::authority::activation_evidence_v2(pid, request, captured, |data| {
            prepared.copy_exact(&data.encode()).is_ok()
        })
    } else {
        crate::iommu::authority::activation_prepare_v2(pid, request, captured, |reply| {
            prepared.copy_exact(&reply.encode()).is_ok()
        })
    };
    match result {
        Ok(()) => 0,
        Err(Error::Invalid) => -errno::EINVAL,
        Err(Error::Permission) => -errno::EPERM,
        Err(Error::Unavailable) => -errno::ENOSYS,
        Err(Error::Capacity | Error::Busy) => -errno::EBUSY,
        Err(Error::HardwareUnknown | Error::HardwareRejected) => -errno::EIO,
    }
}

fn sys_exo_eventtx_observe_v1(input: u64, output: u64, reserved: u64) -> isize {
    use abi::errno::{EINVAL, EPERM};
    use abi::eventtx::{EventTxObserveReplyV1, EventTxObserveRequestV1};
    if input == 0 || output == 0 || reserved != 0 {
        return -EINVAL;
    }
    let mut raw = [0u8; core::mem::size_of::<EventTxObserveRequestV1>()];
    if copy_bytes_from_user(input, &mut raw).is_err() {
        return -EINVAL;
    }
    let request =
        unsafe { core::ptr::read_unaligned(raw.as_ptr().cast::<EventTxObserveRequestV1>()) };
    if !request.canonical() {
        return -EINVAL;
    }
    let Some(pid) = crate::proc::current_pid() else {
        return -EPERM;
    };
    let namespace = crate::namespace::binding_or_unbound(pid).pid;
    let prepared = match crate::arch::aarch64::usermode::prepare_user_write_range(
        output,
        core::mem::size_of::<EventTxObserveReplyV1>(),
    ) {
        Ok(prepared) => prepared,
        Err(()) => return -EINVAL,
    };
    let operand = crate::cap::table::ExactCapabilityMutationRequestV1::scoped(
        pid,
        request.capability,
        crate::cap::Rights::R.bits(),
        namespace,
        abi::capability::CapabilityDomain::PID,
    );
    let Some(captured) = crate::cap::table::ExactCapabilityMutationAuthorityV1::capture(&[operand])
    else {
        return -EPERM;
    };
    if crate::namespace::binding_or_unbound(pid).pid != namespace {
        return -EPERM;
    }
    let Some(reply) = captured.observe_eventtx(pid, namespace, request) else {
        return -EPERM;
    };
    if prepared.copy_exact(&reply.encode()).is_err() {
        return -EINVAL;
    }
    0
}

fn sys_exo_eventtx_projection_v1(input: u64, output: u64, reserved: u64) -> isize {
    use abi::errno::{EBUSY, EINVAL, EPERM};
    use abi::eventtx::{
        EventTxProjectionReplyV1, EventTxProjectionRequestV1, PROJECTION_PUBLISH_V1,
        PROJECTION_WITHDRAW_V1,
    };
    if input == 0 || reserved != 0 {
        return -EINVAL;
    }
    let mut raw = [0u8; core::mem::size_of::<EventTxProjectionRequestV1>()];
    if copy_bytes_from_user(input, &mut raw).is_err() {
        return -EINVAL;
    }
    let request =
        unsafe { core::ptr::read_unaligned(raw.as_ptr().cast::<EventTxProjectionRequestV1>()) };
    if !request.canonical() || (request.operation == PROJECTION_WITHDRAW_V1) != (output == 0) {
        return -EINVAL;
    }
    let Some(pid) = crate::proc::current_pid() else {
        return -EPERM;
    };
    let namespace = crate::namespace::binding_or_unbound(pid).pid;
    let target_namespace = if request.operation == abi::eventtx::PROJECTION_PREVIEW_V1 {
        namespace
    } else {
        crate::namespace::binding_or_unbound(
            crate::cap::resid::ResId::new(request.target_root.res_id).payload(),
        )
        .pid
    };
    let prepared = if output != 0 {
        match crate::arch::aarch64::usermode::prepare_user_write_range(
            output,
            core::mem::size_of::<EventTxProjectionReplyV1>(),
        ) {
            Ok(prepared) => Some(prepared),
            Err(()) => return -EINVAL,
        }
    } else {
        None
    };
    let (control, _address_pin) = if request.operation == abi::eventtx::PROJECTION_PREVIEW_V1 {
        let Some(control) = crate::cap::table::EventTxProjectionCapControlV1::capture(
            pid,
            namespace,
            target_namespace,
            request,
        ) else {
            return -EPERM;
        };
        (control, None)
    } else {
        let root = match RootMutationRequestV1::from_owned_capability(request.target_root) {
            Ok(root) => root,
            Err(error) => return error,
        };
        let source = crate::cap::table::ExactCapabilityMutationRequestV1::scoped(
            pid,
            request.source,
            crate::cap::Rights::D.bits(),
            namespace,
            abi::capability::CapabilityDomain::PID,
        );
        let authority = match RootMutationAuthorityV1::capture_with_additional(root, &[source]) {
            Ok(authority) => authority,
            Err(error) => return error,
        };
        if !authority.revalidate(authority.expected_root())
            || authority.target_namespace != target_namespace
            || crate::namespace::binding_or_unbound(pid).pid != namespace
        {
            return -EPERM;
        }
        let RootMutationAuthorityV1 {
            address_pin,
            capability_authority,
            ..
        } = authority;
        let Some(control) = crate::cap::table::EventTxProjectionCapControlV1::from_captured(
            capability_authority,
            pid,
            namespace,
            target_namespace,
            request,
        ) else {
            return -EPERM;
        };
        (control, Some(address_pin))
    };
    if request.operation == PROJECTION_WITHDRAW_V1 {
        return match control.withdraw_exact() {
            Ok(()) => 0,
            Err(_) => -EPERM,
        };
    }
    let cap = control.projection();
    let mut reply = EventTxProjectionReplyV1 {
        version: 1,
        size: 32,
        flags: 0,
        capability: cap,
        publication_epoch: 0,
    };
    if request.operation == PROJECTION_PUBLISH_V1 {
        let publication = match control.reserve_publish() {
            Ok(publication) => publication,
            Err(_) => return -EBUSY,
        };
        reply.publication_epoch = publication.publication_epoch();
        let bytes = unsafe {
            core::slice::from_raw_parts(
                (&reply as *const EventTxProjectionReplyV1).cast::<u8>(),
                core::mem::size_of::<EventTxProjectionReplyV1>(),
            )
        };
        if prepared
            .as_ref()
            .expect("prepared output")
            .copy_exact(bytes)
            .is_err()
        {
            return -EINVAL;
        }
        publication.commit_infallible();
    } else {
        let bytes = unsafe {
            core::slice::from_raw_parts(
                (&reply as *const EventTxProjectionReplyV1).cast::<u8>(),
                core::mem::size_of::<EventTxProjectionReplyV1>(),
            )
        };
        if prepared
            .as_ref()
            .expect("prepared output")
            .copy_exact(bytes)
            .is_err()
        {
            return -EINVAL;
        }
    }
    0
}

fn telemetry_guard_tick(current_tick: u64) {
    let cnt = read_cntpct();
    let freq = read_cntfrq();
    if freq == 0 {
        return;
    }
    let prev_tick = TELEMETRY_STALL_LAST_TICK.swap(current_tick, Ordering::Relaxed);
    let prev_cnt = TELEMETRY_STALL_LAST_CNT.swap(cnt, Ordering::Relaxed);
    if prev_cnt == 0 {
        return;
    }
    if current_tick != prev_tick {
        if TELEMETRY_STALL_ACTIVE.swap(false, Ordering::Relaxed) {
            let delta = cnt.wrapping_sub(prev_cnt);
            let _ = writeln!(
                UartWriter,
                "[TIMER] tick recovered tick={} cnt_delta={} freq={}",
                current_tick, delta, freq
            );
        }
        return;
    }
    let delta = cnt.wrapping_sub(prev_cnt);
    let threshold = core::cmp::max(1, freq / 2);
    if delta < threshold {
        return;
    }
    let was_active = TELEMETRY_STALL_ACTIVE.swap(true, Ordering::Relaxed);
    if !was_active {
        let _ = writeln!(
            UartWriter,
            "[TIMER] tick stall detected tick={} cnt_delta={} freq={}",
            current_tick, delta, freq
        );
        log_timer_state("telemetry-stall");
    }
    let last_kick = TELEMETRY_STALL_LAST_KICK_CNT.load(Ordering::Relaxed);
    if cnt.wrapping_sub(last_kick) >= threshold {
        TELEMETRY_STALL_LAST_KICK_CNT.store(cnt, Ordering::Relaxed);
        enable_timer(1000);
        enable_ppi(TIMER_PPI);
        set_ppi_pending(TIMER_PPI);
        let _ = writeln!(UartWriter, "[TIMER] telemetry kick rearmed");
    }
}

fn sys_exo_telemetry(out_uva: u64, len: u64) -> isize {
    use abi::TelemetryV1;
    if out_uva == 0 {
        return -errno::EINVAL;
    }
    let required = core::mem::size_of::<TelemetryV1>();
    if len < required as u64 {
        return -errno::EINVAL;
    }
    let scheduler_ticks = crate::arch::aarch64::tick_count();
    let snapshot = TelemetryV1 {
        version: 2,
        quantum_preempts: 0,
        scheduler_ticks,
        user_page_faults: USER_PAGE_FAULT_COUNT.load(Ordering::Relaxed),
        last_user_page_fault_addr: LAST_USER_PAGE_FAULT_ADDR.load(Ordering::Relaxed),
        last_user_page_fault_code: LAST_USER_PAGE_FAULT_CODE.load(Ordering::Relaxed),
        last_user_page_fault_pid: LAST_USER_PAGE_FAULT_PID.load(Ordering::Relaxed),
    };
    telemetry_guard_tick(scheduler_ticks);
    let bytes = unsafe {
        core::slice::from_raw_parts(&snapshot as *const TelemetryV1 as *const u8, required)
    };
    if copy_snapshot_to_user(out_uva, bytes).is_err() {
        return -errno::EINVAL;
    }
    0
}

fn sys_exo_abi_query(out_uva: u64, len: u64) -> isize {
    use abi::errno::EINVAL;
    if out_uva == 0 {
        return -EINVAL;
    }
    let feature_bits =
        crate::proc::bootinfo_seal::published_abi_feature_words(abi::version::EXO_ABI_ARCH_AARCH64);
    let header_len = core::mem::size_of::<abi::bootinfo::ExoAbiHeaderV1>()
        + feature_bits.len() * core::mem::size_of::<u64>();
    if len < header_len as u64 {
        return -EINVAL;
    }
    let header = abi::bootinfo::ExoAbiHeaderV1 {
        magic: abi::version::EXO_ABI_MAGIC,
        abi_major: abi::version::EXO_ABI_MAJOR,
        abi_minor: abi::version::EXO_ABI_MINOR,
        header_len: header_len as u16,
        arch_id: abi::version::EXO_ABI_ARCH_AARCH64,
        endian: abi::version::EXO_ABI_ENDIAN_LE,
        ptr_width: abi::version::EXO_ABI_PTR_WIDTH_64,
        callconv: abi::version::EXO_ABI_CALLCONV_AAPCS64,
        feature_bits_len: feature_bits.len() as u16,
        reserved0: 0,
        bootinfo_len: 0,
    };
    let header_bytes = unsafe {
        core::slice::from_raw_parts(
            (&header as *const abi::bootinfo::ExoAbiHeaderV1).cast::<u8>(),
            core::mem::size_of::<abi::bootinfo::ExoAbiHeaderV1>(),
        )
    };
    if copy_bytes_to_user(out_uva, header_bytes).is_err() {
        return -EINVAL;
    }
    let feature_bytes = unsafe {
        core::slice::from_raw_parts(
            feature_bits.as_ptr() as *const u8,
            feature_bits.len() * core::mem::size_of::<u64>(),
        )
    };
    if copy_bytes_to_user(out_uva + header_bytes.len() as u64, feature_bytes).is_err() {
        return -EINVAL;
    }
    0
}

fn sys_exo_iommu_control_v2(request_ptr: u64, output_ptr: u64) -> isize {
    use crate::iommu::authority::Error;
    use abi::{
        errno,
        iommu_control::{Reply, Request},
    };
    if request_ptr == 0 || output_ptr == 0 {
        return -errno::EINVAL;
    }
    let mut bytes = [0u8; core::mem::size_of::<Request>()];
    if copy_bytes_from_user(request_ptr, &mut bytes).is_err() {
        return -errno::EINVAL;
    }
    let request = unsafe { core::ptr::read_unaligned(bytes.as_ptr().cast::<Request>()) };
    if !request.canonical() {
        return -errno::EINVAL;
    }
    let Some(pid) = crate::proc::current_pid() else {
        return -errno::EPERM;
    };
    if request.operation == abi::iommu_control::READ_PCI_CONFIG {
        let output = match crate::arch::aarch64::usermode::prepare_user_write_range(
            output_ptr,
            core::mem::size_of::<abi::iommu_control::PciConfigReadV2>(),
        ) {
            Ok(output) => output,
            Err(()) => return -errno::EINVAL,
        };
        if output
            .copy_exact(&[0u8; core::mem::size_of::<abi::iommu_control::PciConfigReadV2>()])
            .is_err()
        {
            return -errno::EINVAL;
        }
        let observed = match crate::iommu::authority::read_pci_config_v2(pid, request) {
            Ok(value) => value,
            Err(Error::Invalid) => return -errno::EINVAL,
            Err(Error::Permission) => return -errno::EPERM,
            Err(Error::Unavailable) => return -errno::ENOSYS,
            Err(Error::Capacity | Error::Busy) => return -errno::EBUSY,
            Err(Error::HardwareUnknown | Error::HardwareRejected) => return -errno::EIO,
        };
        let bytes = unsafe {
            core::slice::from_raw_parts(
                (&observed as *const abi::iommu_control::PciConfigReadV2).cast::<u8>(),
                core::mem::size_of_val(&observed),
            )
        };
        if output.copy_exact(bytes).is_err() {
            // A selected config read can consume device state. Losing its
            // prepared output is not permission to repeat that observation.
            crate::proc::proc_group_exit_preclaimed_fail_stop();
        }
        return 0;
    }
    let output = match crate::arch::aarch64::usermode::prepare_user_write_range(
        output_ptr,
        core::mem::size_of::<Reply>(),
    ) {
        Ok(output) => output,
        Err(()) => return -errno::EINVAL,
    };
    if output
        .copy_exact(&[0u8; core::mem::size_of::<Reply>()])
        .is_err()
    {
        return -errno::EINVAL;
    }
    let reply = match crate::iommu::authority::control(pid, request) {
        Ok(reply) => reply,
        Err(Error::Invalid) => return -errno::EINVAL,
        Err(Error::Permission) => return -errno::EPERM,
        Err(Error::Unavailable) => return -errno::ENOSYS,
        Err(Error::Capacity | Error::Busy) => return -errno::EBUSY,
        Err(Error::HardwareUnknown | Error::HardwareRejected) => return -errno::EIO,
    };
    let bytes = unsafe {
        core::slice::from_raw_parts(
            (&reply as *const Reply).cast::<u8>(),
            core::mem::size_of::<Reply>(),
        )
    };
    if output.copy_exact(bytes).is_err() {
        crate::proc::proc_group_exit_preclaimed_fail_stop();
    }
    0
}

fn sys_exo_iommu_map_run_v2(request_ptr: u64, output_ptr: u64) -> isize {
    use crate::iommu::authority::Error;
    use abi::{
        errno,
        iommu_control::{MapRunReplyV2, MapRunRequestV2},
    };
    use alloc::vec::Vec;
    if request_ptr == 0 || output_ptr == 0 {
        return -errno::EINVAL;
    }
    let mut bytes = [0u8; core::mem::size_of::<MapRunRequestV2>()];
    if copy_bytes_from_user(request_ptr, &mut bytes).is_err() {
        return -errno::EINVAL;
    }
    let request = unsafe { core::ptr::read_unaligned(bytes.as_ptr().cast::<MapRunRequestV2>()) };
    if !request.canonical() {
        return -errno::EINVAL;
    }
    let Some(pid) = crate::proc::current_pid() else {
        return -errno::EPERM;
    };
    let cap_size = core::mem::size_of::<crate::cap::Capability>();
    let count = request.page_count as usize;
    let mut pages = Vec::new();
    if pages.try_reserve_exact(count).is_err() {
        return -errno::EBUSY;
    }
    for ordinal in 0..count {
        let mut raw = [0u8; core::mem::size_of::<crate::cap::Capability>()];
        let Some(address) = request
            .page_caps_ptr
            .checked_add((ordinal * cap_size) as u64)
        else {
            return -errno::EINVAL;
        };
        if copy_bytes_from_user(address, &mut raw).is_err() {
            return -errno::EINVAL;
        }
        pages.push(unsafe {
            core::ptr::read_unaligned(raw.as_ptr().cast::<crate::cap::Capability>())
        });
    }
    // Every input is owned before retaining output MappingLease or CAP/RES
    // custody. No ambient user pointer is read again across the hardware suffix.
    let output = match crate::arch::aarch64::usermode::prepare_user_write_range(
        output_ptr,
        core::mem::size_of::<MapRunReplyV2>(),
    ) {
        Ok(output) => output,
        Err(()) => return -errno::EINVAL,
    };
    if output
        .copy_exact(&[0u8; core::mem::size_of::<MapRunReplyV2>()])
        .is_err()
    {
        return -errno::EINVAL;
    }
    let reply = match crate::iommu::authority::map_owned_run(pid, request, &pages) {
        Ok(reply) => reply,
        Err(Error::Invalid) => return -errno::EINVAL,
        Err(Error::Permission) => return -errno::EPERM,
        Err(Error::Unavailable) => return -errno::ENOSYS,
        Err(Error::Capacity | Error::Busy) => return -errno::EBUSY,
        Err(Error::HardwareUnknown | Error::HardwareRejected) => return -errno::EIO,
    };
    let bytes = unsafe {
        core::slice::from_raw_parts(
            (&reply as *const MapRunReplyV2).cast::<u8>(),
            core::mem::size_of::<MapRunReplyV2>(),
        )
    };
    if output.copy_exact(bytes).is_err() {
        crate::proc::proc_group_exit_preclaimed_fail_stop();
    }
    0
}

fn sys_exo_iommu_probe_v2(input: u64, output: u64, reserved: u64) -> isize {
    use crate::iommu::authority::Error;
    use abi::iommu_probe as wire;
    let error_code = |error| match error {
        Error::Invalid => -errno::EINVAL,
        Error::Permission => -errno::EPERM,
        Error::Capacity | Error::Busy => -errno::EBUSY,
        Error::Unavailable => -errno::ENOSYS,
        Error::HardwareUnknown | Error::HardwareRejected => -errno::EIO,
    };
    let Some(pid) = crate::proc::current_pid() else {
        return -errno::EPERM;
    };
    if input == 0 || reserved != 0 {
        return -errno::EINVAL;
    }
    let mut bytes = [0u8; core::mem::size_of::<wire::Request>()];
    if copy_bytes_from_user(input, &mut bytes).is_err() {
        return -errno::EINVAL;
    }
    let request = unsafe { core::ptr::read_unaligned(bytes.as_ptr().cast::<wire::Request>()) };
    if !request.canonical() {
        return -errno::EINVAL;
    }
    if request.operation == wire::AUDIT {
        let prepared = match crate::arch::aarch64::usermode::prepare_user_write_range(
            output,
            core::mem::size_of::<wire::FaultAuditV2>(),
        ) {
            Ok(value) => value,
            Err(()) => return -errno::EINVAL,
        };
        let zero = [0u8; core::mem::size_of::<wire::FaultAuditV2>()];
        if prepared.copy_exact(&zero).is_err() {
            return -errno::EINVAL;
        }
        let audit = match crate::iommu::authority::probe_audit_v2(pid, request) {
            Ok(value) => value,
            Err(error) => return error_code(error),
        };
        let bytes = unsafe {
            core::slice::from_raw_parts(
                (&audit as *const wire::FaultAuditV2).cast::<u8>(),
                core::mem::size_of::<wire::FaultAuditV2>(),
            )
        };
        if prepared.copy_exact(bytes).is_err() {
            crate::proc::proc_group_exit_preclaimed_fail_stop();
        }
        return 0;
    }
    if request.operation != wire::OBSERVE {
        if output != 0 {
            return -errno::EINVAL;
        }
        // Owned input only; no prepared output reader can precede N=2 writers.
        return match crate::iommu::authority::probe_control_v2(pid, request) {
            Ok(()) => 0,
            Err(error) => error_code(error),
        };
    }
    let prepared = match crate::arch::aarch64::usermode::prepare_user_write_range(
        output,
        core::mem::size_of::<wire::Observation>(),
    ) {
        Ok(prepared) => prepared,
        Err(()) => return -errno::EINVAL,
    };
    let zero = [0u8; core::mem::size_of::<wire::Observation>()];
    if prepared.copy_exact(&zero).is_err() {
        return -errno::EINVAL;
    }
    let observation = match crate::iommu::authority::probe_observe_v2(pid, request) {
        Ok(observation) => observation,
        Err(error) => return error_code(error),
    };
    let bytes = unsafe {
        core::slice::from_raw_parts(
            (&observation as *const wire::Observation).cast::<u8>(),
            core::mem::size_of::<wire::Observation>(),
        )
    };
    // Actual fault drain may already have advanced the retained cursor. A
    // copyout invariant loss is never a retryable ordinary syscall failure.
    if prepared.copy_exact(bytes).is_err() {
        crate::proc::proc_group_exit_preclaimed_fail_stop();
    }
    0
}

fn sys_exo_iommu_binding_delegation_v2(input: u64, reserved1: u64, reserved2: u64) -> isize {
    use crate::cap::table::{ExactCapabilityMutationRequestV1, IommuBindingDelegationCapControlV2};
    use crate::iommu::authority::Error;
    use abi::errno::{EBUSY, EINVAL, EIO, ENOSYS, EPERM};
    if input == 0 || reserved1 != 0 || reserved2 != 0 {
        return -EINVAL;
    }
    let mut raw = [0u8; core::mem::size_of::<abi::iommu_control::BindingDelegationRequestV2>()];
    if copy_bytes_from_user(input, &mut raw).is_err() {
        return -EINVAL;
    }
    let request = unsafe {
        core::ptr::read_unaligned(
            raw.as_ptr()
                .cast::<abi::iommu_control::BindingDelegationRequestV2>(),
        )
    };
    if !request.canonical() {
        return -EINVAL;
    }
    let Some(pid) = crate::proc::current_pid() else {
        return -EPERM;
    };
    let namespace = crate::namespace::binding_or_unbound(pid).pid;
    let root = match RootMutationRequestV1::from_owned_capability(request.target_root) {
        Ok(root) => root,
        Err(error) => return error,
    };
    let additional = [request.root, request.binding].map(|cap| {
        ExactCapabilityMutationRequestV1::scoped(
            pid,
            cap,
            abi::iommu_control::RIGHTS,
            namespace,
            abi::capability::CapabilityDomain::PID,
        )
    });
    let authority = match RootMutationAuthorityV1::capture_with_additional(root, &additional) {
        Ok(authority) => authority,
        Err(error) => return error,
    };
    if !authority.revalidate(authority.expected_root())
        || crate::namespace::binding_or_unbound(pid).pid != namespace
    {
        return -EPERM;
    }
    let RootMutationAuthorityV1 {
        binding: _,
        target_namespace,
        address_pin,
        capability_authority,
    } = authority;
    let Some(guard) = IommuBindingDelegationCapControlV2::from_captured(
        capability_authority,
        pid,
        namespace,
        target_namespace,
        request,
    ) else {
        return -EPERM;
    };
    match crate::iommu::authority::binding_delegation_v2(pid, request, guard, &address_pin) {
        Ok(()) => 0,
        Err(Error::Invalid) => -EINVAL,
        Err(Error::Permission) => -EPERM,
        Err(Error::Capacity | Error::Busy) => -EBUSY,
        Err(Error::Unavailable) => -ENOSYS,
        Err(Error::HardwareUnknown | Error::HardwareRejected) => -EIO,
    }
}

fn sys_exo_endpoint_mmio_query_target_v1(input: u64, output: u64) -> isize {
    use crate::iommu::authority::Error;
    use abi::{
        endpoint_mmio as wire,
        errno::{EBUSY, EINVAL, EIO, ENOSYS, EPERM},
    };
    if input == 0 || output == 0 {
        return -EINVAL;
    }
    let mut bytes = [0u8; core::mem::size_of::<wire::QueryTargetRequest>()];
    if copy_bytes_from_user(input, &mut bytes).is_err() {
        return -EINVAL;
    }
    let request =
        unsafe { core::ptr::read_unaligned(bytes.as_ptr().cast::<wire::QueryTargetRequest>()) };
    if !request.canonical() {
        return -EINVAL;
    }
    let Some(pid) = crate::proc::current_pid() else {
        return -EPERM;
    };
    let owned = match RootMutationRequestV1::from_owned_capability(request.target_root) {
        Ok(owned) => owned,
        Err(error) => return error,
    };
    // Prefault before the actual pair; prepare RAM output within that same
    // pair before CAP custody. Never stack caller reader and target writer.
    let prepared = match crate::arch::aarch64::usermode::PreparedEndpointMmioQueryOutputV1::capture(
        owned.target_pid_hint(),
        output,
    ) {
        Ok(prepared) => prepared,
        Err(error) => return error,
    };
    let address = match prepared.target() {
        Ok(address) => address,
        Err(()) => return -EBUSY,
    };
    let namespace = crate::namespace::binding_or_unbound(pid).pid;
    let requests = [request.iommu_root, request.endpoint].map(|cap| {
        crate::cap::table::ExactCapabilityMutationRequestV1::scoped(
            pid,
            cap,
            abi::iommu_control::RIGHTS,
            namespace,
            abi::capability::CapabilityDomain::PID,
        )
    });
    let roots = match RootMutationAuthorityV1::capture_with_additional(owned, &requests) {
        Ok(roots) => roots,
        Err(error) => return error,
    };
    if roots.target_pid() != address.pid()
        || !roots.revalidate(address.root())
        || crate::namespace::binding_or_unbound(pid).pid != namespace
    {
        return -EPERM;
    }
    let descriptor = match crate::iommu::authority::query_mmio_target_v1(
        pid,
        request,
        &address,
        roots.capability_authority(),
    ) {
        Ok(descriptor) => descriptor,
        Err(Error::Permission) => return -EPERM,
        Err(Error::Invalid) => return -EINVAL,
        Err(Error::Unavailable) => return -ENOSYS,
        Err(Error::Busy | Error::Capacity) => return -EBUSY,
        Err(Error::HardwareUnknown | Error::HardwareRejected) => return -EIO,
    };
    if !prepared.revalidate()
        || !address.revalidate()
        || !roots.revalidate(address.root())
        || crate::namespace::binding_or_unbound(pid).pid != namespace
    {
        return -EPERM;
    }
    let bytes = unsafe {
        core::slice::from_raw_parts(
            (&descriptor as *const wire::Descriptor).cast::<u8>(),
            core::mem::size_of::<wire::Descriptor>(),
        )
    };
    if prepared.copy_exact(bytes).is_ok() {
        0
    } else {
        -EINVAL
    }
}

fn sys_exo_endpoint_mmio_v1(operation: u64, input: u64, output: u64) -> isize {
    use crate::memory::arch::aarch64::ExactPageTableMutationAuthorityV1;
    use abi::endpoint_mmio as wire;
    use abi::endpoint_mmio_failure::{Record as FailureRecord, Request as FailureRequest, Site};
    use abi::errno::{EBUSY, EINVAL, EPERM};
    let mut observation = (operation == wire::UNPROJECT as u64).then(|| FailureRecord::new(input));
    let status = (|| {
        let Some(pid) = crate::proc::current_pid() else {
            return -EPERM;
        };
        if let Some(record) = observation.as_mut() {
            record.issuer = Some(pid);
            record.site = Site::Arguments;
        }
        if operation == wire::QUERY_TARGET as u64 {
            return sys_exo_endpoint_mmio_query_target_v1(input, output);
        }
        if operation == wire::QUERY_SELF as u64 || operation == wire::QUERY_SELF_WINDOW as u64 {
            if operation == wire::QUERY_SELF_WINDOW as u64
                && !wire::canonical_self_window_selector(input)
            {
                return -EINVAL;
            }
            let prepared = match crate::arch::aarch64::usermode::prepare_user_write_range(
                output,
                core::mem::size_of::<wire::Descriptor>(),
            ) {
                Ok(prepared) => prepared,
                Err(()) => return -EINVAL,
            };
            let result = if operation == wire::QUERY_SELF_WINDOW as u64 {
                crate::iommu::authority::query_mmio_self_window_v1(pid, input)
            } else {
                crate::iommu::authority::query_mmio_self_v1(pid, input)
            };
            let descriptor = match result {
                Ok(descriptor) => descriptor,
                Err(_) => return -EPERM,
            };
            let bytes = unsafe {
                core::slice::from_raw_parts(
                    (&descriptor as *const wire::Descriptor).cast::<u8>(),
                    core::mem::size_of::<wire::Descriptor>(),
                )
            };
            return if prepared.copy_exact(bytes).is_ok() {
                0
            } else {
                -EINVAL
            };
        }
        // Mutation has no output owner. Complete all user copies before the
        // target writer -> MappingLease -> RES -> one CapTable batch begins.
        if output != 0 || input == 0 {
            return -EINVAL;
        }
        let (project, unproject, target_cap, root_cap, endpoint_cap) = match operation as usize {
            wire::PROJECT => {
                let mut bytes = [0u8; core::mem::size_of::<wire::ProjectRequest>()];
                if copy_bytes_from_user(input, &mut bytes).is_err() {
                    return -EINVAL;
                }
                let request = unsafe {
                    core::ptr::read_unaligned(bytes.as_ptr().cast::<wire::ProjectRequest>())
                };
                if !request.canonical() {
                    return -EINVAL;
                }
                (
                    Some(request),
                    None,
                    request.target_root,
                    request.iommu_root,
                    request.endpoint,
                )
            }
            wire::UNPROJECT => {
                if let Some(record) = observation.as_mut() {
                    record.site = Site::UserCopy;
                }
                let mut bytes = [0u8; core::mem::size_of::<wire::UnprojectRequest>()];
                if copy_bytes_from_user(input, &mut bytes).is_err() {
                    return -EINVAL;
                }
                let request = unsafe {
                    core::ptr::read_unaligned(bytes.as_ptr().cast::<wire::UnprojectRequest>())
                };
                if let Some(record) = observation.as_mut() {
                    record.site = Site::RequestShape;
                    record.request = Some(FailureRequest {
                        iommu_root: request.iommu_root.res_id,
                        endpoint: request.endpoint.res_id,
                        target_root: request.target_root.res_id,
                        generation: request.generation,
                    });
                }
                if !request.canonical() {
                    return -EINVAL;
                }
                (
                    None,
                    Some(request),
                    request.target_root,
                    request.iommu_root,
                    request.endpoint,
                )
            }
            _ => return -EINVAL,
        };
        let owned = match RootMutationRequestV1::from_owned_capability(target_cap) {
            Ok(owned) => owned,
            Err(error) => {
                if let Some(record) = observation.as_mut() {
                    record.site = Site::RootRequest;
                    record.source_errno = Some(error.unsigned_abs() as i64);
                }
                return error;
            }
        };
        let captured = if let Some(record) = observation.as_mut() {
            ExactPageTableMutationAuthorityV1::capture_for_endpoint_unproject(
                owned.target_pid_hint(),
                record,
            )
        } else {
            ExactPageTableMutationAuthorityV1::capture_deferred(owned.target_pid_hint())
        };
        let address = match captured {
            Ok(address) => address,
            Err(status) if operation == wire::UNPROJECT as u64 => return status,
            Err(_) => return -EBUSY,
        };
        let namespace = crate::namespace::binding_or_unbound(pid).pid;
        let requests = [root_cap, endpoint_cap].map(|cap| {
            crate::cap::table::ExactCapabilityMutationRequestV1::scoped(
                pid,
                cap,
                abi::iommu_control::RIGHTS,
                namespace,
                abi::capability::CapabilityDomain::PID,
            )
        });
        let roots = match RootMutationAuthorityV1::capture_with_additional(owned, &requests) {
            Ok(roots) => roots,
            Err(error) => {
                if let Some(record) = observation.as_mut() {
                    record.site = Site::RootAuthority;
                    record.source_errno = Some(error.unsigned_abs() as i64);
                }
                return error;
            }
        };
        if let Some(record) = observation.as_mut() {
            record.site = Site::RootRevalidation;
        }
        if roots.target_pid() != address.pid() || !roots.revalidate(address.root()) {
            return -EPERM;
        }
        let result = match (project, unproject) {
            (Some(request), None) => crate::iommu::authority::project_mmio_v1(
                pid,
                request,
                &address,
                roots.capability_authority(),
            ),
            (None, Some(request)) => crate::iommu::authority::unproject_mmio_v1(
                pid,
                request,
                &address,
                roots.capability_authority(),
                observation
                    .as_mut()
                    .expect("UNPROJECT observation is call-local"),
            ),
            _ => return -EINVAL,
        };
        if result.is_ok() && !roots.revalidate(address.root()) {
            crate::proc::proc_group_exit_preclaimed_fail_stop();
        }
        match result {
            Ok(()) => 0,
            Err(crate::iommu::authority::Error::Permission) => -EPERM,
            Err(crate::iommu::authority::Error::Invalid) => -EINVAL,
            Err(_) => -EBUSY,
        }
    })();
    if status != 0 && status != wire::UNPROJECT_DEFERRED_READERS_ACTIVE {
        if let Some(mut record) = observation {
            record.status = status as i64;
            crate::memory::mapping_lease::observe_endpoint_mmio_failure(record);
        }
    }
    status
}

#[inline(always)]
#[cfg(all(kagiroi_linux_personality_active, not(test)))]
pub(crate) fn sys_exo_lend_shared_read(
    request_ptr: u64,
    out_ptr: u64,
    reserved: u64,
    resolve: impl FnOnce(u32, u64, u64) -> Option<crate::iommu::dma::SharedReadRun>,
) -> isize {
    use abi::errno::{EBUSY, EINVAL, EPERM};
    use abi::iommu_control::{SharedDmaReadReply, SharedDmaReadRequest};
    if reserved != 0 || request_ptr == 0 || out_ptr == 0 {
        return -EINVAL;
    }
    let mut raw = [0u8; core::mem::size_of::<SharedDmaReadRequest>()];
    if copy_unlocked_from_user(request_ptr, &mut raw).is_err() {
        return -EINVAL;
    }
    let request = unsafe { core::ptr::read_unaligned(raw.as_ptr().cast::<SharedDmaReadRequest>()) };
    let Some(pid) = crate::proc::current_pid() else {
        return -EPERM;
    };
    if !abi::iommu_control::dma_binding_selector_v2_canonical(request.binding) {
        return -EPERM;
    }
    let len = core::mem::size_of::<SharedDmaReadReply>();
    // Prepared before the run is resolved, with no lock held (12-10).
    let Ok(output) =
        crate::arch::aarch64::usermode::copy::prepare_unlocked_user_write(out_ptr, len)
    else {
        return -EINVAL;
    };
    let Some(run) = resolve(pid, request.address, request.bytes) else {
        return -EINVAL;
    };
    let (registration, reply) =
        match crate::iommu::dma::prepare_shared_read(pid, request.binding, run) {
            Ok(v) => v,
            Err(
                crate::iommu::dma::DmaError::NotOwned
                | crate::iommu::dma::DmaError::InvalidPageCapability,
            ) => return -EPERM,
            Err(crate::iommu::dma::DmaError::TableFull | crate::iommu::dma::DmaError::Overlap) => {
                return -EBUSY;
            }
            Err(_) => return -EINVAL,
        };
    let Ok(publication) = registration.reserve_capability_publication() else {
        return -EBUSY;
    };
    if let Err(error) = publication.commit_exact_mapping() {
        return error.syscall_errno();
    }
    let bytes =
        unsafe { core::slice::from_raw_parts(core::ptr::addr_of!(reply).cast::<u8>(), len) };
    if output.copy_exact(bytes).is_err() {
        dma_register_output_fail_stop();
    }
    0
}

fn sys_exo_register_dma(request_ptr: u64, out_ptr: u64, reserved: u64) -> isize {
    use crate::iommu::dma::{DmaError, prepare_register_region};
    use abi::errno::{EBUSY, EINVAL, EPERM};
    use alloc::vec::Vec;

    if request_ptr == 0 || reserved != 0 {
        return -EINVAL;
    }
    let mut raw = [0u8; core::mem::size_of::<abi::iommu_control::DmaRegistrationRequestV2>()];
    if copy_unlocked_from_user(request_ptr, &mut raw).is_err() {
        return -EINVAL;
    }
    let request = unsafe {
        core::ptr::read_unaligned(
            raw.as_ptr()
                .cast::<abi::iommu_control::DmaRegistrationRequestV2>(),
        )
    };
    if !request.canonical() {
        return -EINVAL;
    }
    let page_caps_ptr = request.page_caps_ptr;
    let page_cap_count = u64::from(request.page_cap_count);

    let capability_size = core::mem::size_of::<crate::cap::Capability>();
    let Some(page_cap_bytes) = usize::try_from(page_cap_count)
        .ok()
        .and_then(|count| count.checked_mul(capability_size))
    else {
        return -EINVAL;
    };
    if out_ptr == 0
        || page_caps_ptr == 0
        || page_cap_count == 0
        || page_cap_count > crate::iommu::dma::MAX_DMA_PAGE_CAPS_PER_REGISTRATION_V1 as u64
        || !validate_user_range(out_ptr, capability_size)
        || !validate_user_range(page_caps_ptr, page_cap_bytes)
    {
        return -EINVAL;
    }
    let Some(pid) = crate::proc::current_pid() else {
        return -EPERM;
    };
    let mut page_caps = Vec::new();
    if page_caps
        .try_reserve_exact(page_cap_count as usize)
        .is_err()
    {
        return -EBUSY;
    }
    for index in 0..page_cap_count {
        let mut raw = [0u8; core::mem::size_of::<crate::cap::Capability>()];
        let Some(address) = index
            .checked_mul(capability_size as u64)
            .and_then(|offset| page_caps_ptr.checked_add(offset))
        else {
            return -EINVAL;
        };
        if copy_unlocked_from_user(address, &mut raw).is_err() {
            return -EINVAL;
        }
        page_caps.push(unsafe {
            core::ptr::read_unaligned(raw.as_ptr().cast::<crate::cap::Capability>())
        });
    }
    // All user inputs are owned before acquiring output MappingLease/root
    // custody. Retain this same owner through MAP and capability publication;
    // a second ambient copy would allow another thread to replace the output.
    let output = match crate::arch::aarch64::usermode::copy::prepare_unlocked_user_write(
        out_ptr,
        capability_size,
    ) {
        Ok(output) => output,
        Err(_) => return -EINVAL,
    };
    let zero_capability = [0u8; core::mem::size_of::<crate::cap::Capability>()];
    if output.copy_exact(&zero_capability).is_err() {
        return -EINVAL;
    }
    let registration = match prepare_register_region(pid, page_caps.as_slice(), request.binding) {
        Ok(registration) => registration,
        Err(DmaError::Invalid) | Err(DmaError::Overflow) => return -EINVAL,
        Err(DmaError::NotOwned) | Err(DmaError::InvalidPageCapability) => return -EPERM,
        Err(DmaError::NonContiguous) | Err(DmaError::Overlap) => return -EINVAL,
        Err(DmaError::TableFull) | Err(DmaError::ClaimFailed) => return -EBUSY,
    };
    let capability = registration.capability();
    let bytes = unsafe {
        core::slice::from_raw_parts(
            (&capability as *const crate::cap::Capability).cast::<u8>(),
            capability_size,
        )
    };
    let registration = match registration.reserve_capability_publication() {
        Ok(registration) => registration,
        Err(_) => return -EBUSY,
    };
    if let Err(error) = registration.commit_exact_mapping() {
        return error.syscall_errno();
    }
    if output.copy_exact(bytes).is_err() {
        dma_register_output_fail_stop();
    }
    0
}

#[cold]
#[track_caller]
fn dma_register_output_fail_stop() -> ! {
    #[cfg(test)]
    panic!("committed DMA capability lost prepared output custody");
    #[cfg(not(test))]
    crate::stop::kernel_stop(
        abi::stop_record::StopClass::Invariant,
        crate::stop::SyscallStopReason::DmaRegisterOutput,
        &[],
    );
}

fn read_user_cap(cap_ptr: u64) -> Result<Capability, isize> {
    use abi::errno::EINVAL;

    if cap_ptr == 0 {
        return Err(-EINVAL);
    }
    let mut raw = [0u8; core::mem::size_of::<Capability>()];
    // Every caller reads its capability first, before any lock or effect
    // (a server's doorbell `EVENT_SIGNAL` among them; 12-10).
    if copy_unlocked_from_user(cap_ptr, &mut raw).is_err() {
        return Err(-EINVAL);
    }
    let cap = unsafe { core::ptr::read_unaligned(raw.as_ptr() as *const Capability) };
    Ok(cap)
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct RootMutationAuthorityBindingV1 {
    capability: crate::cap::Capability,
    resource_authority: crate::cap::res_table::ResAuthoritySnapshotV1,
    target_pid: u32,
    expected_root: u64,
    address_revision: u64,
}

impl RootMutationAuthorityBindingV1 {
    fn from_exact_observation(
        capability: crate::cap::Capability,
        resource_authority: crate::cap::res_table::ResAuthoritySnapshotV1,
        address_identity: crate::proc::execution_address_identity::ProcExecutionAddressIdentityV1,
        capability_valid: bool,
    ) -> Option<Self> {
        let resource = ResId::new(capability.res_id);
        if !capability_valid
            || resource.ty() != abi::proc::ENV_ROOT_RESOURCE_TYPE
            || resource.payload() == 0
            || resource.payload() != address_identity.pid
            || resource_authority.meta.owner != address_identity.pid
            || resource_authority.meta.generation == 0
            || resource_authority.incarnation == 0
            || !crate::cap::Rights::from_bits(capability.rights)
                .is_some_and(|rights| rights.contains(crate::cap::Rights::M))
            || address_identity.root == 0
            || address_identity.address_revision == 0
        {
            return None;
        }
        Some(Self {
            capability,
            resource_authority,
            target_pid: address_identity.pid,
            expected_root: address_identity.root,
            address_revision: address_identity.address_revision,
        })
    }

    fn matches_current_state(
        self,
        observed_resource_authority: crate::cap::res_table::ResAuthoritySnapshotV1,
        observed_address_pid: u32,
        observed_address_root: u64,
        observed_address_revision: u64,
        capability_valid: bool,
        address_pin_valid: bool,
    ) -> bool {
        capability_valid
            && address_pin_valid
            && self.resource_authority == observed_resource_authority
            && observed_resource_authority.meta.owner == self.target_pid
            && observed_resource_authority.meta.generation != 0
            && observed_resource_authority.incarnation != 0
            && observed_address_pid == self.target_pid
            && observed_address_root == self.expected_root
            && observed_address_revision == self.address_revision
    }
}

/// Move-only authority for one exact target-resident root capability and one
/// exact AArch64 execution-address incarnation. CreateEnv intentionally copies
/// the token to its creator while retaining the authoritative CapSlot in the
/// target table, so this preserves that bearer/delegation contract without
/// reducing authorization to the token payload.
struct RootMutationAuthorityV1 {
    binding: RootMutationAuthorityBindingV1,
    target_namespace: abi::namespace::NamespaceId,
    // Address identity drops first; the batch then releases CapTable before
    // its canonical RES dependency pins.
    address_pin: crate::proc::execution_address_identity::ProcExecutionAddressIdentityPinV1,
    capability_authority: crate::cap::table::ExactCapabilityMutationAuthorityV1,
}

impl RootMutationAuthorityV1 {
    // User-memory input is already owned. This suffix may run beneath target
    // MappingLease custody and must never reacquire it through user-copy.
    fn capture_with_additional(
        request: RootMutationRequestV1,
        additional: &[crate::cap::table::ExactCapabilityMutationRequestV1],
    ) -> Result<Self, isize> {
        use abi::errno::EPERM;

        let capability = request.capability();
        let target_pid = request.target_pid_hint();
        let target_namespace = crate::namespace::binding_or_unbound(target_pid).pid;
        let root_request = crate::cap::table::ExactCapabilityMutationRequestV1::scoped(
            target_pid,
            capability,
            crate::cap::Rights::M.bits(),
            target_namespace,
            abi::capability::CapabilityDomain::PID,
        );
        let request_count = additional.len().checked_add(1).ok_or(-EPERM)?;
        let mut requests = alloc::vec::Vec::new();
        requests
            .try_reserve_exact(request_count)
            .map_err(|_| -EPERM)?;
        requests.push(root_request);
        requests.extend_from_slice(additional);
        // An exit elsewhere closes the resource table for a moment. That
        // refusal changed nothing and says nothing about the authority, so the
        // caller hears "ask again"; only EPERM means it is not entitled.
        let fence_refusals = crate::RES_TABLE.owner_fence_refusals();
        let Some(capability_authority) =
            crate::cap::table::ExactCapabilityMutationAuthorityV1::capture(&requests)
        else {
            return Err(
                if crate::RES_TABLE.owner_fence_refusals() != fence_refusals {
                    -abi::errno::EAGAIN
                } else {
                    -EPERM
                },
            );
        };
        let resource_authority = capability_authority
            .authority_for(capability)
            .ok_or(-EPERM)?;
        // This mirror is lock-free and Proc-owned. It is acquired only after
        // RES/CapTable and excludes the Proc writer for the mutation lifetime.
        let address_identity =
            crate::proc::execution_address_identity::proc_execution_address_identity_for_pid(
                target_pid,
            )
            .ok_or(-EPERM)?;
        let address_pin =
            crate::proc::execution_address_identity::pin_proc_execution_address_identity_exact(
                address_identity,
            )
            .ok_or(-EPERM)?;
        let binding = RootMutationAuthorityBindingV1::from_exact_observation(
            capability,
            resource_authority,
            address_identity,
            true,
        )
        .ok_or(-EPERM)?;
        if crate::namespace::binding_or_unbound(target_pid).pid != target_namespace
            || !capability_authority.revalidate_all()
            || !binding.matches_current_state(
                resource_authority,
                address_pin.pid(),
                address_pin.root(),
                address_pin.address_revision(),
                crate::cap::verify_with_authority(&capability, resource_authority),
                address_pin.revalidate(),
            )
        {
            return Err(-EPERM);
        }
        Ok(Self {
            binding,
            target_namespace,
            address_pin,
            capability_authority,
        })
    }

    const fn target_pid(&self) -> u32 {
        self.binding.target_pid
    }

    const fn expected_root(&self) -> u64 {
        self.binding.expected_root
    }

    fn revalidate(&self, guarded_root: u64) -> bool {
        guarded_root == self.binding.expected_root
            && crate::namespace::binding_or_unbound(self.binding.target_pid).pid
                == self.target_namespace
            && self.capability_authority.revalidate_all()
            && self.binding.matches_current_state(
                self.binding.resource_authority,
                self.address_pin.pid(),
                self.address_pin.root(),
                self.address_pin.address_revision(),
                crate::cap::verify_with_authority(
                    &self.binding.capability,
                    self.binding.resource_authority,
                ),
                self.address_pin.revalidate(),
            )
    }

    fn capability_authority(&self) -> &crate::cap::table::ExactCapabilityMutationAuthorityV1 {
        &self.capability_authority
    }
}

fn sys_exo_claim(res_id: u64, rights: u64, receipt_ptr: u64) -> isize {
    use crate::cap::Rights;
    use crate::cap::resid::ResId;
    use crate::exo::{ExoErr, prepare_exo_claim_publication};
    use abi::capability::ClaimReceiptV1;
    use abi::errno::{EBUSY, EPERM};

    let (Ok(res_id), Ok(rights)) = (u32::try_from(res_id), u32::try_from(rights)) else {
        return -EPERM;
    };
    if receipt_ptr == 0 {
        return -EPERM;
    }
    let receipt_size = core::mem::size_of::<ClaimReceiptV1>();
    // Prepared before the claim, with no lock held (12-10).
    let user_output = match crate::arch::aarch64::usermode::copy::prepare_unlocked_user_write(
        receipt_ptr,
        receipt_size,
    ) {
        Ok(output) => output,
        Err(_) => return -EPERM,
    };
    let res = ResId::new(res_id);
    let Some(rights) = Rights::from_bits(rights) else {
        return -EPERM;
    };
    let Some(cur_pid) = crate::proc::current_pid() else {
        return -EPERM;
    };
    match prepare_exo_claim_publication(res, cur_pid, rights) {
        Ok(publication) => {
            let receipt = publication.receipt();
            let bytes = unsafe {
                core::slice::from_raw_parts(
                    (&receipt as *const ClaimReceiptV1).cast::<u8>(),
                    receipt_size,
                )
            };
            if user_output.copy_exact(bytes).is_err() {
                return -EPERM;
            }
            publication.commit();
            0
        }
        Err(ExoErr::Busy) => -EBUSY,
        Err(ExoErr::Perm) | Err(ExoErr::NotFound) => -EPERM,
        Err(ExoErr::Access) => -EPERM,
    }
}

fn sys_exo_grant(pid: u64, cap_ptr: u64, domain_raw: u64, lease_out: u64) -> isize {
    use crate::exo::{ExoErr, exo_grant, exo_grant_with_publication_custody};
    use abi::capability::CapabilityDomain;
    use abi::errno::{EBUSY, EINVAL, EPERM};

    let Ok(to_pid) = u32::try_from(pid) else {
        return -EINVAL;
    };
    if cap_ptr == 0 || to_pid == 0 || !abi::proc::pid_layout_is_valid_v1(to_pid) {
        return -EINVAL;
    }

    let cap_raw = match read_user_cap(cap_ptr) {
        Ok(cap) => cap,
        Err(code) => return code,
    };
    let cap = crate::cap::Capability {
        res_id: cap_raw.res_id,
        rights: cap_raw.rights,
        mac: cap_raw.mac,
    };
    let Ok(domain_raw) = u16::try_from(domain_raw) else {
        return -EINVAL;
    };
    let Some(domain) = CapabilityDomain::try_from_raw(domain_raw) else {
        return -EINVAL;
    };

    let Some(from_pid) = crate::proc::current_pid() else {
        return -EPERM;
    };
    let res = crate::cap::resid::ResId::new(cap.res_id);

    let Some(rights) = crate::cap::Rights::from_bits(cap.rights) else {
        return -EPERM;
    };
    if lease_out != 0 {
        let zero: u32 = 0;
        let bytes = unsafe {
            core::slice::from_raw_parts(
                &zero as *const u32 as *const u8,
                core::mem::size_of::<u32>(),
            )
        };
        if copy_unlocked_to_user(lease_out, bytes).is_err() {
            return -EINVAL;
        }
        if rights.contains(crate::cap::Rights::D)
            && !rights.contains(crate::cap::Rights::T)
            && crate::cap::table::contains(to_pid, res)
        {
            return -EBUSY;
        }
    }

    let leased_delegation = lease_out != 0
        && rights.contains(crate::cap::Rights::D)
        && !rights.contains(crate::cap::Rights::T);
    let publication = if leased_delegation {
        match exo_grant_with_publication_custody(to_pid, &cap, from_pid, domain, true) {
            Ok(Some(publication)) => Some(publication),
            Ok(None) => return -EPERM,
            Err(ExoErr::Busy) => return -EBUSY,
            Err(ExoErr::Perm) | Err(ExoErr::NotFound) | Err(ExoErr::Access) => return -EPERM,
        }
    } else {
        match exo_grant(to_pid, &cap, from_pid, domain) {
            Ok(()) => {}
            Err(ExoErr::Busy) => return -EBUSY,
            Err(ExoErr::Perm) | Err(ExoErr::NotFound) => return -EPERM,
            Err(ExoErr::Access) => return -EPERM,
        }
        None
    };

    if leased_delegation {
        let publication = publication.expect("leased D grant must return publication custody");
        let lease_id =
            match crate::cap::lease::create(from_pid, to_pid, res, publication.identity()) {
                Ok(id) => id,
                Err(_) => {
                    drop(publication);
                    return -EBUSY;
                }
            };
        let bytes = unsafe {
            core::slice::from_raw_parts(
                &lease_id as *const u32 as *const u8,
                core::mem::size_of::<u32>(),
            )
        };
        if copy_bytes_to_user(lease_out, bytes).is_err() {
            drop(publication);
            crate::cap::lease::destroy(lease_id);
            return -EINVAL;
        }
        if publication.commit().is_err() {
            crate::cap::lease::destroy(lease_id);
            return -EBUSY;
        }
    }
    0
}

fn sys_exo_revoke(cap_ptr: u64, lease_id: u64, deadline_ticks: u64, flags: u64) -> isize {
    use crate::exo::{ExoErr, exo_revoke_self};
    use abi::errno::{EBUSY, EINVAL, ENOENT, EPERM};

    if cap_ptr == 0 || flags != 0 {
        return -EINVAL;
    }
    let cap_raw = match read_user_cap(cap_ptr) {
        Ok(cap) => cap,
        Err(code) => return code,
    };
    let cap = crate::cap::Capability {
        res_id: cap_raw.res_id,
        rights: cap_raw.rights,
        mac: cap_raw.mac,
    };
    let Some(cur) = crate::proc::current_pid() else {
        return -EPERM;
    };

    if lease_id == 0 {
        return match exo_revoke_self(&cap, cur) {
            Ok(()) => 0,
            Err(ExoErr::Perm) => -EPERM,
            Err(ExoErr::NotFound) => -ENOENT,
            Err(ExoErr::Busy) => -EBUSY,
            Err(ExoErr::Access) => -EPERM,
        };
    }

    let Ok(lease_id) = u32::try_from(lease_id) else {
        return -EINVAL;
    };
    if !crate::cap::verify(&cap) {
        return -EPERM;
    }
    let Some(rights) = crate::cap::Rights::from_bits(cap.rights) else {
        return -EPERM;
    };
    if !rights.contains(crate::cap::Rights::S) {
        return -EPERM;
    }
    let res = crate::cap::resid::ResId::new(cap.res_id);
    if !crate::cap::table::contains(cur, res) {
        return -EPERM;
    }
    let now_tick = crate::cap::lease::now_tick();
    match crate::cap::lease::begin_revoke(cur, lease_id, now_tick, deadline_ticks) {
        Ok(()) => 0,
        Err(crate::cap::lease::LeaseError::NotFound) => -ENOENT,
        Err(crate::cap::lease::LeaseError::Perm) => -EPERM,
        Err(crate::cap::lease::LeaseError::Busy) => -EBUSY,
        Err(crate::cap::lease::LeaseError::Invalid) => -EINVAL,
        Err(crate::cap::lease::LeaseError::NoNotice) => -EINVAL,
    }
}

fn sys_exo_spawn_endpoint_bind(result_ptr: u64, result_len: u64) -> isize {
    use crate::cap::Rights;
    use crate::cap::resid::ResId;
    use abi::errno::{EBUSY, EFAULT, EINVAL, EPERM};
    use abi::proc::{
        SPAWN_ENDPOINT_LEASE_SIZE_V1, SPAWN_ENDPOINT_LEASE_VERSION_V1,
        SPAWN_ENDPOINT_RESOURCE_TYPE, SpawnEndpointLeaseV1,
    };

    let result_size = core::mem::size_of::<SpawnEndpointLeaseV1>();
    if result_ptr == 0
        || result_len != result_size as u64
        || !validate_user_range(result_ptr, result_size)
    {
        return -EINVAL;
    }
    let output =
        match crate::arch::aarch64::usermode::copy::prepare_spawn_endpoint_output(result_ptr) {
            Ok(output) => output,
            Err(()) => return -EFAULT,
        };
    let mut binding = match crate::proc::begin_current_initial_spawn_endpoint_bind_exact(output) {
        Ok(binding) => binding,
        Err(output) => {
            drop(output);
            return -EPERM;
        }
    };
    // The exact member stays InFlight across quarantine, rotation, copy and
    // output cleanup. Drop retains post-effect failures as OutcomeUnknown.
    let authority = match binding.rotate_exact() {
        Ok(authority) => authority,
        Err(_) => return -EBUSY,
    };
    let endpoint_pid = authority.meta.owner;
    let endpoint_res = ResId::make(SPAWN_ENDPOINT_RESOURCE_TYPE, endpoint_pid);
    let rights = Rights::S.bits();
    let lease = SpawnEndpointLeaseV1 {
        version: SPAWN_ENDPOINT_LEASE_VERSION_V1,
        size: SPAWN_ENDPOINT_LEASE_SIZE_V1,
        endpoint_pid,
        generation: u64::from(authority.meta.generation),
        token: crate::cap::Capability {
            res_id: endpoint_res.0,
            rights,
            mac: crate::cap::make_mac(endpoint_res.0, rights),
        },
    };
    if abi::proc::validate_spawn_endpoint_lease_v1(&lease, endpoint_pid).is_err() {
        crate::proc::proc_group_exit_preclaimed_fail_stop();
    }
    let bytes = unsafe {
        core::slice::from_raw_parts(
            (&lease as *const SpawnEndpointLeaseV1).cast::<u8>(),
            result_size,
        )
    };
    if binding.copy_exact(bytes).is_err() {
        return -EFAULT;
    }
    binding.finish(true);
    0
}

use crate as kernel;
include!("initial_image_create.rs");

fn copy_env_create_reconcile_receipt_to_user(
    receipt_ptr: u64,
    receipt: &abi::proc::EnvCreateReconcileReceiptV1,
) -> isize {
    let bytes = unsafe {
        core::slice::from_raw_parts(
            (receipt as *const abi::proc::EnvCreateReconcileReceiptV1).cast::<u8>(),
            core::mem::size_of::<abi::proc::EnvCreateReconcileReceiptV1>(),
        )
    };
    // No lock is held; a later reconcile returns the same receipt.
    if copy_unlocked_to_user(receipt_ptr, bytes).is_err() {
        -abi::errno::EFAULT
    } else {
        0
    }
}

fn copy_bootstrap_initial_image_reconcile_receipt_to_user(
    receipt_ptr: u64,
    receipt: &abi::proc::BootstrapInitialImageReconcileReceiptV1,
) -> isize {
    let bytes = unsafe {
        core::slice::from_raw_parts(
            (receipt as *const abi::proc::BootstrapInitialImageReconcileReceiptV1).cast::<u8>(),
            core::mem::size_of::<abi::proc::BootstrapInitialImageReconcileReceiptV1>(),
        )
    };
    // As the reconcile receipt above.
    if copy_unlocked_to_user(receipt_ptr, bytes).is_err() {
        -abi::errno::EFAULT
    } else {
        0
    }
}

/// Reconcile a positive V3 create return whose result copyout did not validate.
///
/// No result-buffer field is accepted here. The original request, raw full PID
/// return, and current creator are matched against retained Kernel custody. A
/// successful receipt is emitted only after exact abort-generation consumption
/// and full target teardown make that PID generation absent.
fn sys_exo_create_env_v3_reconcile(
    receipt_ptr: u64,
    receipt_len: u64,
    request_ptr: u64,
    request_len: u64,
    returned_pid_raw: u64,
    reserved0: u64,
) -> isize {
    use abi::errno::{EBUSY, EFAULT, EINVAL, EPERM};
    use abi::proc::{EnvCreateReconcileReceiptV1, EnvCreateRequestV3};

    let receipt_size = core::mem::size_of::<EnvCreateReconcileReceiptV1>();
    let request_size = core::mem::size_of::<EnvCreateRequestV3>();
    if reserved0 != 0
        || returned_pid_raw > u64::from(u32::MAX)
        || receipt_ptr == 0
        || request_ptr == 0
        || receipt_len != receipt_size as u64
        || request_len != request_size as u64
        || !validate_user_range(receipt_ptr, receipt_size)
        || !validate_user_range(request_ptr, request_size)
    {
        return -EINVAL;
    }
    // Before any effect, with no lock held: wait for a writer (12-10).
    if crate::arch::aarch64::usermode::copy::prepare_unlocked_user_write(receipt_ptr, receipt_size)
        .is_err()
    {
        return -EFAULT;
    }
    let returned_pid = returned_pid_raw as u32;
    if !abi::proc::is_dynamic_pid_v1(returned_pid) {
        return -EINVAL;
    }

    // Copy the original commitment once before mutation. The unvalidated
    // create result and its abort authority are intentionally not arguments.
    let mut raw = [0u8; core::mem::size_of::<EnvCreateRequestV3>()];
    if copy_unlocked_from_user(request_ptr, &mut raw).is_err() {
        return -EFAULT;
    }
    let request = unsafe { core::ptr::read_unaligned(raw.as_ptr().cast::<EnvCreateRequestV3>()) };
    if abi::proc::validate_env_create_request_v3(&request).is_err() {
        return -EINVAL;
    }
    let Some(creator_pid) = crate::proc::current_pid() else {
        return -EPERM;
    };
    if request.initiator_pid != creator_pid || request.endpoint_lease.endpoint_pid != creator_pid {
        return -EPERM;
    }

    use crate::proc::initial_image::InitialImageRequestReconcileAuthorityPreflightV1 as Request;
    let reconcile_after_pin_release =
        match crate::proc::initial_image::reserve_initial_image_request_key_reconcile_authority(
            &request,
            returned_pid,
            creator_pid,
        ) {
            Ok(Request::TargetAbsent { receipt }) => {
                return copy_env_create_reconcile_receipt_to_user(receipt_ptr, &receipt);
            }
            Ok(Request::Resume(owner)) => owner,
            Ok(Request::Pending(authority)) => {
                let Ok(claimed) = authority.claim(&request, creator_pid) else {
                    return -EBUSY;
                };
                claimed
                    .commit_abort_generation()
                    .release_pin_for_teardown()
                    .unwrap_or_else(|_| crate::proc::proc_group_exit_preclaimed_fail_stop())
            }
            Err(_) => return -EPERM,
        };

    // No target-absent receipt is valid yet. A busy preparation restored
    // all retirement guards. Preserve the exact claim for this request
    // before returning control, without consuming the abort generation twice.
    let binding = reconcile_after_pin_release.binding();
    let Some((reconcile_after_pin_release, teardown)) =
        crate::sched::execution_creation::advance_reconciliation(
            reconcile_after_pin_release,
            |_| match crate::proc::release_with_quarantine_receipt(returned_pid) {
                Ok(receipt) => Some(receipt),
                Err(crate::proc::ProcError::Busy) => None,
                Err(_) => crate::proc::proc_group_exit_preclaimed_fail_stop(),
            },
            crate::proc::initial_image::InitialImageRequestReconcileAfterPinReleaseV1::defer,
        )
    else {
        return -abi::errno::EINPROGRESS;
    };
    if teardown.teardown().pid != returned_pid {
        crate::proc::proc_group_exit_preclaimed_fail_stop();
    }
    invalidate_context(returned_pid);
    crate::sched::clear_pid_stats(returned_pid);
    if teardown.retired_binding() != Some(binding) {
        crate::proc::proc_group_exit_preclaimed_fail_stop();
    }
    let absent_binding = reconcile_after_pin_release.finish_target_absent();
    if absent_binding != binding {
        crate::proc::proc_group_exit_preclaimed_fail_stop();
    }
    let receipt =
        crate::proc::initial_image::record_initial_image_request_key_target_absent(absent_binding);
    if abi::proc::validate_env_create_reconcile_receipt_v1(
        &request,
        returned_pid,
        creator_pid,
        &receipt,
    )
    .is_err()
    {
        crate::proc::proc_group_exit_preclaimed_fail_stop();
    }
    copy_env_create_reconcile_receipt_to_user(receipt_ptr, &receipt)
}

/// Reserved/bootstrap delivery reconciliation. The unvalidated bootstrap result and
/// its abort token are deliberately absent from this interface.
fn sys_exo_create_bootstrap_initial_image_reconcile(
    receipt_ptr: u64,
    receipt_len: u64,
    expected_reserved_pid_raw: u64,
    delivery_epoch: u64,
    reserved0: u64,
    reserved1: u64,
) -> isize {
    use abi::errno::{EBUSY, EFAULT, EINVAL, EPERM};
    use abi::proc::BootstrapInitialImageReconcileReceiptV1;

    let receipt_size = core::mem::size_of::<BootstrapInitialImageReconcileReceiptV1>();
    if reserved0 != 0
        || reserved1 != 0
        || expected_reserved_pid_raw > u64::from(u32::MAX)
        || delivery_epoch == 0
        || delivery_epoch > abi::proc::BOOTSTRAP_INITIAL_IMAGE_DELIVERY_EPOCH_MAX_V1
        || receipt_ptr == 0
        || receipt_len != receipt_size as u64
        || !validate_user_range(receipt_ptr, receipt_size)
    {
        return -EINVAL;
    }
    // Before any effect, with no lock held: wait for a writer (12-10).
    if crate::arch::aarch64::usermode::copy::prepare_unlocked_user_write(receipt_ptr, receipt_size)
        .is_err()
    {
        return -EFAULT;
    }
    let expected_reserved_pid = expected_reserved_pid_raw as u32;
    let Some(creator_pid) = crate::proc::current_pid() else {
        return -EPERM;
    };

    use crate::proc::initial_image::BootstrapInitialImageDeliveryReconcileAuthorityPreflightV1 as Delivery;
    let after_pin_release = match
        crate::proc::initial_image::reserve_bootstrap_initial_image_delivery_reconcile_authority(
            expected_reserved_pid, delivery_epoch, creator_pid,
        )
    {
        Ok(Delivery::TargetAbsent { receipt }) => return copy_bootstrap_initial_image_reconcile_receipt_to_user(receipt_ptr, &receipt),
        Ok(Delivery::Resume(owner)) => owner,
        Ok(Delivery::Pending(authority)) => {
            let Ok(claim) = authority.claim() else {
                return -EBUSY;
            };
            claim.release_pin_for_teardown()
                .unwrap_or_else(|_| crate::proc::proc_group_exit_preclaimed_fail_stop())
        }
        Err(_) => return -EPERM,
    };
    let Some((after_pin_release, teardown)) =
        crate::sched::execution_creation::advance_reconciliation(
            after_pin_release,
            |owner| match crate::proc::release_reconciling_bootstrap(owner) {
                Ok(receipt) => Some(receipt),
                Err(crate::proc::ProcError::Busy) => None,
                Err(_) => crate::proc::proc_group_exit_preclaimed_fail_stop(),
            },
            crate::proc::initial_image::BootstrapInitialImageDeliveryAfterPinReleaseV1::defer,
        )
    else {
        return -abi::errno::EINPROGRESS;
    };
    if teardown.pid != expected_reserved_pid {
        crate::proc::proc_group_exit_preclaimed_fail_stop();
    }
    invalidate_context(expected_reserved_pid);
    crate::sched::clear_pid_stats(expected_reserved_pid);
    let receipt = crate::proc::initial_image::finish_bootstrap_initial_image_delivery_target_absent(
        after_pin_release,
    );
    if abi::proc::validate_bootstrap_initial_image_reconcile_receipt_v1(
        expected_reserved_pid,
        creator_pid,
        delivery_epoch,
        &receipt,
    )
    .is_err()
    {
        crate::proc::proc_group_exit_preclaimed_fail_stop();
    }
    copy_bootstrap_initial_image_reconcile_receipt_to_user(receipt_ptr, &receipt)
}

/// Which step of `abort_initial_image_transaction` refused. Diagnostic only:
/// every reason still answers the same errno, so no caller branches on it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum InitialImageAbortRefusalReasonV1 {
    AuthorityMismatch,
    AuthorityReserve,
    AuthorityDrift,
    GenerationUnauthenticated,
    EndpointMetaUnknown,
    EndpointPinLost,
    NotAbortableByCreator,
    CreatorPhaseBusy,
    InvalidationRefused,
    TombstoneReserve,
    TeardownFailed,
}

impl InitialImageAbortRefusalReasonV1 {
    const fn label(self) -> &'static str {
        match self {
            Self::AuthorityMismatch => "authority_mismatch",
            Self::AuthorityReserve => "authority_reserve",
            Self::AuthorityDrift => "authority_drift",
            Self::GenerationUnauthenticated => "generation_unauthenticated",
            Self::EndpointMetaUnknown => "endpoint_meta_unknown",
            Self::EndpointPinLost => "endpoint_pin_lost",
            Self::NotAbortableByCreator => "not_abortable_by_creator",
            Self::CreatorPhaseBusy => "creator_phase_busy",
            Self::InvalidationRefused => "invalidation_refused",
            Self::TombstoneReserve => "tombstone_reserve",
            Self::TeardownFailed => "teardown_failed",
        }
    }
}

/// What a refused abort left behind.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum InitialImageAbortClosureV1 {
    /// The abort authority was restored untouched; a later abort may succeed.
    AuthorityRetained,
    /// The target was closed as unknown outcome and stays non-runnable.
    Quarantined,
    /// Quarantine itself failed; the step that needed it is in `reason`.
    QuarantineFailed,
}

impl InitialImageAbortClosureV1 {
    const fn label(self) -> &'static str {
        match self {
            Self::AuthorityRetained => "authority_retained",
            Self::Quarantined => "quarantined",
            Self::QuarantineFailed => "quarantine_failed",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct InitialImageAbortRefusalV1 {
    reason: InitialImageAbortRefusalReasonV1,
    closure: InitialImageAbortClosureV1,
}

impl InitialImageAbortRefusalV1 {
    const fn retained(reason: InitialImageAbortRefusalReasonV1) -> Self {
        Self {
            reason,
            closure: InitialImageAbortClosureV1::AuthorityRetained,
        }
    }

    const fn quarantined(reason: InitialImageAbortRefusalReasonV1) -> Self {
        Self {
            reason,
            closure: InitialImageAbortClosureV1::Quarantined,
        }
    }

    const fn quarantine_failed(reason: InitialImageAbortRefusalReasonV1) -> Self {
        Self {
            reason,
            closure: InitialImageAbortClosureV1::QuarantineFailed,
        }
    }
}

/// One diagnostic line per refused abort, so an `-EBUSY` seen by libOS names
/// the exact refusing step. Never an acceptance witness.
fn log_initial_image_abort_refusal(
    site: &str,
    target_pid: u32,
    creator_pid: u32,
    refusal: InitialImageAbortRefusalV1,
) {
    crate::serial_println!(
        "[EXO][INITIAL_IMAGE_ABORT] refused site={} target={} creator={} reason={} closure={} role=initial_image_abort_refusal acceptance_eligible=0 direct_merge=0 release_proof=0",
        site,
        target_pid,
        creator_pid,
        refusal.reason.label(),
        refusal.closure.label()
    );
}

/// Close every failure after the initial image became visible. Normal abort
/// removes the target exactly. If that transaction cannot start or complete,
/// the fallback consumes retained custody, poisons both admission mirrors,
/// and attempts generic runtime-generation teardown. A failed teardown stays
/// permanently quarantined/non-introducible; no undelivered raw token is
/// reconstructed into retry authority.
fn abort_or_quarantine_create_failure(
    target_pid: u32,
    creator_pid: u32,
    abort_cap: crate::cap::Capability,
    root: u64,
) {
    if let Err(refusal) =
        abort_initial_image_transaction(target_pid, creator_pid, abort_cap, root, false)
    {
        log_initial_image_abort_refusal("create_failure", target_pid, creator_pid, refusal);
        crate::proc::initial_image::quarantine_initial_image_unknown_outcome(target_pid)
            .unwrap_or_else(|_| crate::proc::proc_group_exit_preclaimed_fail_stop());
        crate::proc::poison_creation(target_pid);
        close_undelivered_abort_resource_or_fail_stop(target_pid, creator_pid, abort_cap);
        let closed = release_unpublished_image(target_pid, None, || {});
        if closed.is_err() {
            if let Ok(introduction) =
                crate::sched::execution_retirement::begin_introduction(target_pid)
            {
                drop(introduction);
                crate::proc::proc_group_exit_preclaimed_fail_stop();
            }
        }
    }
    invalidate_context(target_pid);
    crate::sched::clear_pid_stats(target_pid);
}

/// Take down a process no program ever ran in. Its abort resource is spent by
/// now, so a refusal that passes by itself must not be the last word.
///
/// The resource table closes for an exit only while nobody holds a row of it,
/// and that includes this caller: the endpoint that proved the caller may
/// abort is handed in and let go first. Held on, it refused this release for
/// good, and every other program's exit as long as it was asked for.
fn release_unpublished_image(
    target_pid: u32,
    endpoint_pin: Option<
        crate::cap::res_table::ResOwnerReadPinV1<'_, { crate::cap::res_table::RES_TABLE_SIZE }>,
    >,
    finish: impl FnOnce(),
) -> Result<crate::memory::proc_mem::ProcMemTeardownReceipt, crate::proc::ProcError> {
    drop(endpoint_pin);
    // The next program must not find this place while its record still carries
    // the caller's mark, or it would be refused for nothing.
    crate::proc::with_deferred_slot_reuse(target_pid, || {
        let teardown = release_unpublished_image_now(target_pid)?;
        finish();
        Ok(teardown)
    })
}

fn release_unpublished_image_now(
    target_pid: u32,
) -> Result<crate::memory::proc_mem::ProcMemTeardownReceipt, crate::proc::ProcError> {
    crate::proc::retained_exit::release_outlasting_an_exit(
        || {
            if crate::proc::is_reserved_pid(target_pid) {
                crate::proc::release_reserved_bootstrap_failed_with_teardown_receipt(target_pid)
            } else {
                crate::proc::release_with_teardown_receipt(target_pid)
            }
        },
        |error| matches!(error, crate::proc::ProcError::Busy),
        crate::arch::aarch64::usermode::context::wait_for_interrupt_preserving_exception_return,
    )
}

/// Consume an abort resource that never crossed a successful create copyout.
/// The exact current generation is authenticated against the locally retained
/// token before release. An owner lock, generation drift, or foreign owner is
/// an invariant loss: silently retaining it would leak a creator-owned table
/// entry across target PID reuse, while reconstructing a token would fabricate
/// authority.
fn close_undelivered_abort_resource_or_fail_stop(
    target_pid: u32,
    creator_pid: u32,
    abort_cap: crate::cap::Capability,
) {
    let abort_res = crate::cap::resid::ResId::new(abort_cap.res_id);
    let Some(authority) = crate::RES_TABLE.authority_snapshot_of(abort_res) else {
        return;
    };
    let meta = authority.meta;
    if meta.owner == 0 {
        return;
    }
    if meta.owner != creator_pid
        || abort_res.ty() != abi::proc::ENV_ABORT_RESOURCE_TYPE
        || abort_res.payload() != target_pid
        || abort_cap.rights != crate::cap::Rights::A.bits()
        || !crate::cap::verify_with_authority(&abort_cap, authority)
    {
        crate::proc::proc_group_exit_preclaimed_fail_stop();
    }
    let guard = crate::RES_TABLE
        .reserve_authority_outlasting_an_exit(abort_res, authority)
        .unwrap_or_else(|_| crate::proc::proc_group_exit_preclaimed_fail_stop());
    if !guard.matches_authority_exact(abort_res, authority) {
        crate::proc::proc_group_exit_preclaimed_fail_stop();
    }
    guard.commit_release();
    if crate::RES_TABLE
        .authority_snapshot_of(abort_res)
        .is_some_and(|current| current.meta.owner != 0)
    {
        crate::proc::proc_group_exit_preclaimed_fail_stop();
    }
}

fn quarantine_authenticated_initial_image_unknown_exact(
    target_pid: u32,
    authenticated: &mut Option<
        crate::proc::initial_image::InitialImageAuthenticatedAbortGenerationV1,
    >,
) -> Result<(), ()> {
    crate::proc::initial_image::quarantine_initial_image_unknown_outcome(target_pid)
        .map_err(|_| ())?;
    crate::proc::poison_creation(target_pid);
    crate::proc::initial_image::record_initial_image_closed_transaction_exact(
        authenticated
            .take()
            .unwrap_or_else(|| crate::proc::proc_group_exit_preclaimed_fail_stop()),
    );
    Ok(())
}

fn abort_initial_image_transaction(
    target_pid: u32,
    creator_pid: u32,
    abort_cap: crate::cap::Capability,
    root: u64,
    retain_receipt_tombstone: bool,
) -> Result<
    (
        crate::memory::proc_mem::ProcMemTeardownReceipt,
        Option<crate::proc::initial_image::InitialImageAbortGenerationConsumedTombstoneV1>,
    ),
    InitialImageAbortRefusalV1,
> {
    use InitialImageAbortRefusalReasonV1 as Reason;
    use InitialImageAbortRefusalV1 as Refusal;

    let abort_res = crate::cap::resid::ResId::new(abort_cap.res_id);
    let Some(resource_authority) =
        crate::RES_TABLE
            .authority_snapshot_of(abort_res)
            .filter(|authority| {
                authority.meta.owner == creator_pid
                    && abort_res.ty() == abi::proc::ENV_ABORT_RESOURCE_TYPE
                    && abort_res.payload() == target_pid
                    && abort_cap.rights == crate::cap::Rights::A.bits()
                    && crate::cap::verify_with_authority(&abort_cap, *authority)
            })
    else {
        return Err(Refusal::retained(Reason::AuthorityMismatch));
    };
    let meta = resource_authority.meta;
    let authority = crate::RES_TABLE
        .reserve_authority_outlasting_an_exit(abort_res, resource_authority)
        .map_err(|_| Refusal::retained(Reason::AuthorityReserve))?;
    if !authority.matches_authority_exact(abort_res, resource_authority) {
        return Err(Refusal::retained(Reason::AuthorityDrift));
    }
    let mut authenticated = Some(
        crate::proc::initial_image::authenticate_initial_image_abort_generation_exact(
            target_pid,
            creator_pid,
            root,
            abort_cap,
            resource_authority,
            &authority,
        )
        .map_err(|_| Refusal::retained(Reason::GenerationUnauthenticated))?,
    );
    let endpoint_meta =
        match crate::proc::initial_image::current_initial_image_endpoint_meta_by_creator_exact(
            target_pid,
            root,
            creator_pid,
        ) {
            Ok(endpoint_meta) => endpoint_meta,
            Err(_) => {
                quarantine_authenticated_initial_image_unknown_exact(
                    target_pid,
                    &mut authenticated,
                )
                .map_err(|()| Refusal::quarantine_failed(Reason::EndpointMetaUnknown))?;
                authority.commit_release();
                return Err(Refusal::quarantined(Reason::EndpointMetaUnknown));
            }
        };
    let endpoint_pin = match endpoint_meta {
        Some((endpoint_res, endpoint_authority)) => {
            match crate::RES_TABLE.pin_authority(endpoint_res, endpoint_authority) {
                Ok(pin) if pin.matches_authority_exact(endpoint_res, endpoint_authority) => {
                    Some(pin)
                }
                Ok(_) | Err(_) => {
                    quarantine_authenticated_initial_image_unknown_exact(
                        target_pid,
                        &mut authenticated,
                    )
                    .map_err(|()| Refusal::quarantine_failed(Reason::EndpointPinLost))?;
                    authority.commit_release();
                    return Err(Refusal::quarantined(Reason::EndpointPinLost));
                }
            }
        }
        None => None,
    };
    if !crate::proc::initial_image::initial_image_abortable_by_creator_exact(
        target_pid,
        root,
        creator_pid,
    ) {
        quarantine_authenticated_initial_image_unknown_exact(target_pid, &mut authenticated)
            .map_err(|()| Refusal::quarantine_failed(Reason::NotAbortableByCreator))?;
        authority.commit_release();
        return Err(Refusal::quarantined(Reason::NotAbortableByCreator));
    }
    // A refused precommit drain has restored the exact prepared phase. Do
    // not race its mutation owner with a second close through quarantine.
    // The still-live RES reservation is restored by Drop on this return.
    crate::proc::initial_image::reserve_initial_image_creator_phase(
        target_pid,
        creator_pid,
        abort_res.0,
        meta.generation,
        root,
        crate::sched::execution_retirement::PreparedBootstrapCloseV1::Abort,
    )
    .map_err(|_| Refusal::retained(Reason::CreatorPhaseBusy))?;
    let invalidated =
        match crate::proc::initial_image::begin_initial_image_invalidation(target_pid, root) {
            Ok(invalidated) => invalidated,
            Err(_) => {
                quarantine_authenticated_initial_image_unknown_exact(
                    target_pid,
                    &mut authenticated,
                )
                .map_err(|()| Refusal::quarantine_failed(Reason::InvalidationRefused))?;
                authority.commit_release();
                return Err(Refusal::quarantined(Reason::InvalidationRefused));
            }
        };
    let invalidated = invalidated.release_pin_for_teardown();
    let tombstone = if retain_receipt_tombstone {
        let reservation =
            match crate::proc::initial_image::reserve_initial_image_abort_tombstone_before_generation_release(
                authenticated
                    .as_ref()
                    .unwrap_or_else(|| crate::proc::proc_group_exit_preclaimed_fail_stop()),
            ) {
                Ok(reservation) => reservation,
                Err(_) => {
                    invalidated.quarantine_after_failed_teardown();
                    quarantine_authenticated_initial_image_unknown_exact(
                        target_pid,
                        &mut authenticated,
                    )
                    .map_err(|()| Refusal::quarantine_failed(Reason::TombstoneReserve))?;
                    authority.commit_release();
                    return Err(Refusal::quarantined(Reason::TombstoneReserve));
                }
            };
        Some(reservation.arm_generation_release())
    } else {
        None
    };
    // Resource-generation guards deliberately fence group retirement. Once
    // the retained creation has entered INVALIDATED and its address pin is
    // released, consume the one-shot abort authority before opening the Proc
    // teardown frontier. Failure after this point is unknown-outcome closed,
    // never a retry with a recreated token.
    authority.commit_release();
    let mut invalidated = Some(invalidated);
    let teardown = match release_unpublished_image(target_pid, endpoint_pin, || {
        drop(authenticated.take());
        if let Some(invalidated) = invalidated.take() {
            invalidated.clear_after_proc_release();
        }
    }) {
        Ok(teardown) => teardown,
        Err(error) => {
            // The refusal line below names only the step. Keep which part of
            // the teardown refused: the target stays quarantined after this.
            crate::serial_println!(
                "[EXO][INITIAL_IMAGE_ABORT] teardown_error target={} error={:?} role=initial_image_abort_refusal acceptance_eligible=0 direct_merge=0 release_proof=0",
                target_pid,
                error
            );
            invalidated
                .take()
                .unwrap_or_else(|| crate::proc::proc_group_exit_preclaimed_fail_stop())
                .quarantine_after_failed_teardown();
            if let Some(tombstone) = tombstone {
                tombstone.close_failed_teardown_as_quarantine();
            }
            quarantine_authenticated_initial_image_unknown_exact(target_pid, &mut authenticated)
                .map_err(|()| Refusal::quarantine_failed(Reason::TeardownFailed))?;
            return Err(Refusal::quarantined(Reason::TeardownFailed));
        }
    };
    Ok((teardown, tombstone))
}

#[derive(Clone, Copy)]
enum InitialImageCommitAdmissionV1 {
    EndpointBound(abi::execution_lifecycle::ExecutionLifecyclePermitSelectorV1),
    LocalDirect { admission_generation: u64 },
    Bootstrap { admission_generation: u64 },
}

fn commit_initial_image_transaction(
    target_pid: u32,
    creator_pid: u32,
    abort_cap: crate::cap::Capability,
    root: u64,
    admission: InitialImageCommitAdmissionV1,
) -> Result<(), ()> {
    match admission {
        InitialImageCommitAdmissionV1::EndpointBound(selector) => {
            crate::sched::execution_lifecycle_syscall::validate_endpoint_bound_initial_image_precommit_v1(
                creator_pid,
                target_pid,
                root,
                selector,
            )
            .map_err(|_| ())?;
        }
        InitialImageCommitAdmissionV1::LocalDirect {
            admission_generation,
        } => {
            let binding =
                crate::proc::initial_image::dynamic_local_prepared_initial_image_binding_by_creator_exact_v1(
                    target_pid,
                    creator_pid,
                )
                .map_err(|_| ())?;
            if binding.target_root != root || binding.transaction_generation != admission_generation
            {
                return Err(());
            }
        }
        InitialImageCommitAdmissionV1::Bootstrap {
            admission_generation,
        } => {
            let retained_generation =
                crate::proc::initial_image::bootstrap_prepared_initial_image_generation_by_creator_exact_v1(
                    target_pid,
                    root,
                    creator_pid,
                )
                .map_err(|_| ())?;
            if retained_generation != admission_generation {
                return Err(());
            }
        }
    }
    let abort_res = crate::cap::resid::ResId::new(abort_cap.res_id);
    let Some(resource_authority) =
        crate::RES_TABLE
            .authority_snapshot_of(abort_res)
            .filter(|authority| {
                authority.meta.owner == creator_pid
                    && abort_res.ty() == abi::proc::ENV_ABORT_RESOURCE_TYPE
                    && abort_res.payload() == target_pid
                    && abort_cap.rights == crate::cap::Rights::A.bits()
                    && crate::cap::verify_with_authority(&abort_cap, *authority)
            })
    else {
        return Err(());
    };
    let meta = resource_authority.meta;
    let authority = crate::RES_TABLE
        .reserve_authority_outlasting_an_exit(abort_res, resource_authority)
        .map_err(|_| ())?;
    if !authority.matches_authority_exact(abort_res, resource_authority) {
        return Err(());
    }
    let mut authenticated = Some(
        crate::proc::initial_image::authenticate_initial_image_abort_generation_exact(
            target_pid,
            creator_pid,
            root,
            abort_cap,
            resource_authority,
            &authority,
        )
        .map_err(|_| ())?,
    );

    let endpoint_meta =
        match crate::proc::initial_image::current_initial_image_endpoint_meta_by_creator_exact(
            target_pid,
            root,
            creator_pid,
        ) {
            Ok(endpoint_meta) => endpoint_meta,
            Err(_) => {
                quarantine_authenticated_initial_image_unknown_exact(
                    target_pid,
                    &mut authenticated,
                )?;
                authority.commit_release();
                return Err(());
            }
        };
    let _endpoint_pin = match endpoint_meta {
        Some((endpoint_res, endpoint_authority)) => {
            match crate::RES_TABLE.pin_authority(endpoint_res, endpoint_authority) {
                Ok(pin) if pin.matches_authority_exact(endpoint_res, endpoint_authority) => {
                    Some(pin)
                }
                Ok(_) | Err(_) => {
                    quarantine_authenticated_initial_image_unknown_exact(
                        target_pid,
                        &mut authenticated,
                    )?;
                    authority.commit_release();
                    return Err(());
                }
            }
        }
        None => None,
    };
    if !crate::proc::initial_image::initial_image_commit_ready_by_creator_exact(
        target_pid,
        root,
        creator_pid,
    ) {
        quarantine_authenticated_initial_image_unknown_exact(target_pid, &mut authenticated)?;
        authority.commit_release();
        return Err(());
    }
    // Freeze only the creator-owned Bootstrap lane, after live authentication
    // and before any irreversible Proc/image commit. A busy configuration
    // leaves Kernel prepared custody intact and restores the RES reservation
    // by Drop; the libOS caller still owns its separate error/cleanup policy.
    let configuration_freeze = if let InitialImageCommitAdmissionV1::Bootstrap {
        admission_generation,
    } = admission
    {
        Some(
            crate::sched::config::freeze_initial_run_configuration_exact(target_pid).map_err(
                |error| {
                    use crate::sched::config::ConfigTerminalSealErrorV1 as E;
                    use abi::image_replacement_timing::{
                        InitialRunCommitFailureReason as R,
                        InitialRunCommitFailureRecord as Record, InitialRunCommitFailureSite as S,
                    };
                    let (reason, pid, detail) = match error {
                        E::InvalidPid { pid } => (R::ConfigInvalidPid, pid, None),
                        E::WrongOwner { pid } => (R::ConfigWrongOwner, pid, None),
                        E::PhaseUnavailable { pid, phase } => {
                            (R::ConfigPhaseUnavailable, pid, Some(phase))
                        }
                        E::ActiveOperationsPending { pid, count } => {
                            (R::ConfigActiveOperationsPending, pid, Some(count))
                        }
                    };
                    crate::proc::image_replacement_observer::timing::initial_run_commit_failure(
                        Record {
                            core: crate::arch::aarch64::cpu::current_core_id() as u32,
                            creator_pid,
                            target_pid,
                            root,
                            admission_generation,
                            site: S::ConfigFreeze,
                            reason,
                            authenticated_owner: true,
                            reported_pid: Some(pid),
                            detail,
                            subreason: None,
                            rejected_core: None,
                        },
                    );
                },
            )?,
        )
    } else {
        None
    };
    let bootstrap_committing = match admission {
        InitialImageCommitAdmissionV1::Bootstrap {
            admission_generation,
        } => Some(
            crate::proc::initial_image::begin_prepared_bootstrap_initial_image_commit_exact(
                authenticated
                    .as_ref()
                    .unwrap_or_else(|| crate::proc::proc_group_exit_preclaimed_fail_stop()),
                &authority,
                admission_generation,
                configuration_freeze
                    .as_ref()
                    .unwrap_or_else(|| crate::proc::proc_group_exit_preclaimed_fail_stop()),
            )
            .map_err(|_| ())?,
        ),
        _ => None,
    };
    if bootstrap_committing.is_none() {
        // Refused precommit reservation preserves the exact image and RES.
        crate::proc::initial_image::reserve_initial_image_creator_phase(
            target_pid,
            creator_pid,
            abort_res.0,
            meta.generation,
            root,
            crate::sched::execution_retirement::PreparedBootstrapCloseV1::Commit,
        )
        .map_err(|_| ())?;
    }
    let committing = match bootstrap_committing {
        Some(committing) => committing,
        None => match crate::proc::initial_image::begin_initial_image_commit(target_pid, root) {
            Ok(committing) => committing,
            Err(_) => {
                quarantine_authenticated_initial_image_unknown_exact(
                    target_pid,
                    &mut authenticated,
                )?;
                authority.commit_release();
                return Err(());
            }
        },
    };
    let committed = committing.finalize_dormant();
    let proc_suffix = match crate::proc::begin_initial_image_proc_commit_suffix(target_pid) {
        Ok(proc_suffix) => proc_suffix,
        Err(_) => {
            committed.quarantine_unknown_outcome();
            crate::proc::poison_creation(target_pid);
            crate::proc::initial_image::record_initial_image_closed_transaction_exact(
                authenticated
                    .take()
                    .unwrap_or_else(|| crate::proc::proc_group_exit_preclaimed_fail_stop()),
            );
            authority.commit_release();
            return Err(());
        }
    };
    let publish_result = match admission {
        InitialImageCommitAdmissionV1::EndpointBound(selector) => {
            crate::sched::execution_lifecycle_syscall::commit_endpoint_bound_initial_image_v1(
                creator_pid,
                selector,
                committed,
                proc_suffix,
            )
            .map_err(|_| ())
        }
        InitialImageCommitAdmissionV1::LocalDirect {
            admission_generation,
        } => (|| {
            let dynamic = committed.into_dynamic_typed().map_err(|_| ())?;
            let local = dynamic.into_dynamic_local_direct_typed().map_err(|_| ())?;
            let admission_owner = local
                .prepare_local_direct_admission_owner(proc_suffix, admission_generation)
                .map_err(|_| ())?;
            let ready = local
                .handoff_local_direct_before_run_admission(admission_owner)
                .map_err(|_| ())?;
            ready.publish_infallible();
            Ok(())
        })(),
        InitialImageCommitAdmissionV1::Bootstrap {
            admission_generation,
        } => (|| {
            let bootstrap = committed.into_bootstrap_typed().map_err(|_| ())?;
            let admission_owner = bootstrap
                .prepare_boot_service_admission_owner(
                    proc_suffix,
                    admission_generation,
                    configuration_freeze,
                )
                .map_err(|_| ())?;
            let ready = bootstrap
                .handoff_boot_service_before_run_admission(admission_owner)
                .map_err(|_| ())?;
            ready.publish_infallible();
            Ok(())
        })(),
    };
    match publish_result {
        Ok(()) => {
            drop(authenticated.take());
            authority.commit_release();
            Ok(())
        }
        Err(_) => {
            crate::proc::poison_creation(target_pid);
            crate::proc::initial_image::record_initial_image_closed_transaction_exact(
                authenticated
                    .take()
                    .unwrap_or_else(|| crate::proc::proc_group_exit_preclaimed_fail_stop()),
            );
            authority.commit_release();
            Err(())
        }
    }
}

fn sys_exo_initial_image_prepared(root_ptr: u64) -> isize {
    use abi::capability::CapToken;
    use abi::errno::{EBUSY, EINVAL, EPERM};

    let cap_size = core::mem::size_of::<CapToken>();
    if root_ptr == 0 || !validate_user_range(root_ptr, cap_size) {
        return -EINVAL;
    }
    let Some(creator_pid) = crate::proc::current_pid() else {
        return -EPERM;
    };
    let mut raw = [0u8; core::mem::size_of::<CapToken>()];
    if copy_unlocked_from_user(root_ptr, &mut raw).is_err() {
        return -EINVAL;
    }
    let cap = unsafe { core::ptr::read_unaligned(raw.as_ptr().cast::<CapToken>()) };
    let root_res = crate::cap::resid::ResId::new(cap.res_id);
    let target_pid = root_res.payload();
    let exact_rights = abi::proc::ENV_ROOT_CAPABILITY_RIGHTS_V1;
    let Some(authority) = crate::RES_TABLE
        .authority_snapshot_of(root_res)
        .filter(|authority| {
            root_res.ty() == abi::proc::ENV_ROOT_RESOURCE_TYPE
                && authority.meta.owner == target_pid
                && cap.rights == exact_rights
                && crate::cap::verify_with_authority(&cap, *authority)
        })
    else {
        return -EPERM;
    };
    // Preparing changes only the initial-image phase. Keep the exact Root
    // identity without acquiring retirement authority or dropping its live
    // Binding dependencies; the creator/registry/one-use guards remain below.
    // An exit elsewhere closes the table for a moment: nothing has changed
    // yet, so the caller may ask again. Once this pin is held no exit closes it.
    let _root_guard = match crate::RES_TABLE.pin_authority_unless_closed(root_res, authority) {
        Ok(guard) if guard.matches_authority_exact(root_res, authority) => guard,
        Ok(_) => return -EPERM,
        Err(true) => return -abi::errno::EAGAIN,
        Err(false) => return -EBUSY,
    };
    let Some(entry) = crate::proc::PROC_TABLE.lock().get_opt(target_pid) else {
        return -EPERM;
    };
    if !crate::proc::initial_image::initial_image_creator_authorized_exact(
        target_pid,
        entry.cr3_phys,
        creator_pid,
    ) {
        return -EPERM;
    }
    let endpoint_meta =
        match crate::proc::initial_image::current_initial_image_endpoint_meta_by_creator_exact(
            target_pid,
            entry.cr3_phys,
            creator_pid,
        ) {
            Ok(endpoint_meta) => endpoint_meta,
            Err(_) => {
                if crate::proc::initial_image::quarantine_initial_image_unknown_outcome(target_pid)
                    .is_err()
                {
                    return -EBUSY;
                }
                crate::proc::poison_creation(target_pid);
                return -EBUSY;
            }
        };
    let _endpoint_pin = match endpoint_meta {
        Some((endpoint_res, endpoint_authority)) => match crate::RES_TABLE
            .pin_authority(endpoint_res, endpoint_authority)
        {
            Ok(pin) if pin.matches_authority_exact(endpoint_res, endpoint_authority) => Some(pin),
            Ok(_) | Err(_) => {
                if crate::proc::initial_image::quarantine_initial_image_unknown_outcome(target_pid)
                    .is_err()
                {
                    return -EBUSY;
                }
                crate::proc::poison_creation(target_pid);
                return -EBUSY;
            }
        },
        None => None,
    };
    if !crate::proc::initial_image::initial_image_preparable_by_creator_exact(
        target_pid,
        entry.cr3_phys,
        creator_pid,
    ) {
        if crate::proc::initial_image::quarantine_initial_image_unknown_outcome(target_pid).is_err()
        {
            return -EBUSY;
        }
        crate::proc::poison_creation(target_pid);
        return -EBUSY;
    }
    if crate::proc::initial_image::mark_initial_image_prepared_by_creator(
        target_pid,
        entry.cr3_phys,
        creator_pid,
    )
    .is_err()
    {
        if crate::proc::initial_image::quarantine_initial_image_unknown_outcome(target_pid).is_err()
        {
            return -EBUSY;
        }
        crate::proc::poison_creation(target_pid);
        return -EBUSY;
    }
    0
}

fn read_initial_image_abort_authority(
    pid: u64,
    authority_ptr: u64,
) -> Result<
    (
        u32,
        u32,
        abi::proc::EnvAbortCapabilityV1,
        crate::cap::Capability,
    ),
    isize,
> {
    use abi::errno::{EINVAL, EPERM};
    use abi::proc::{ENV_ABORT_CAPABILITY_VERSION_V1, EnvAbortCapabilityV1};

    let Some(target_pid) = resolve_target_pid(pid) else {
        return Err(-EINVAL);
    };
    let Some(creator_pid) = crate::proc::current_pid() else {
        return Err(-EPERM);
    };
    let authority_size = core::mem::size_of::<EnvAbortCapabilityV1>();
    if creator_pid == target_pid
        || authority_ptr == 0
        || !validate_user_range(authority_ptr, authority_size)
    {
        return Err(-EPERM);
    }
    let mut raw = [0u8; core::mem::size_of::<EnvAbortCapabilityV1>()];
    if copy_unlocked_from_user(authority_ptr, &mut raw).is_err() {
        return Err(-EINVAL);
    }
    let authority =
        unsafe { core::ptr::read_unaligned(raw.as_ptr().cast::<EnvAbortCapabilityV1>()) };
    if authority.version != ENV_ABORT_CAPABILITY_VERSION_V1
        || authority.creator_pid != creator_pid
        || authority.target_pid != target_pid
        || authority.reserved0 != 0
    {
        return Err(-EINVAL);
    }
    Ok((target_pid, creator_pid, authority, authority.token))
}

fn sys_exo_initial_image_quarantine(pid: u64, authority_ptr: u64) -> isize {
    use abi::errno::{EBUSY, EPERM};

    let (target_pid, creator_pid, authority, abort_cap) =
        match read_initial_image_abort_authority(pid, authority_ptr) {
            Ok(values) => values,
            Err(error) => return error,
        };
    let abort_res = crate::cap::resid::ResId::new(abort_cap.res_id);
    if abort_res.ty() != abi::proc::ENV_ABORT_RESOURCE_TYPE
        || abort_res.payload() != target_pid
        || abort_cap.rights != crate::cap::Rights::A.bits()
    {
        return -EPERM;
    }
    if crate::proc::initial_image::initial_image_closed_transaction_ack_exact(
        target_pid,
        creator_pid,
        authority.root,
        abort_cap,
    ) {
        // Observation-only acknowledgement. The exact generation was already
        // consumed by the Kernel path that installed the bounded tombstone;
        // no owner, phase, or resource state changes here.
        return 0;
    }
    let Some(resource_authority) =
        crate::RES_TABLE
            .authority_snapshot_of(abort_res)
            .filter(|resource_authority| {
                resource_authority.meta.owner == creator_pid
                    && crate::cap::verify_with_authority(&abort_cap, *resource_authority)
            })
    else {
        return -EPERM;
    };
    let meta = resource_authority.meta;
    let custody = match crate::RES_TABLE.reserve_authority(abort_res, resource_authority) {
        Ok(custody) if custody.matches_authority_exact(abort_res, resource_authority) => custody,
        Ok(_) => return -EPERM,
        Err(_) => return -EBUSY,
    };
    let authenticated =
        match crate::proc::initial_image::authenticate_initial_image_abort_generation_exact(
            target_pid,
            creator_pid,
            authority.root,
            abort_cap,
            resource_authority,
            &custody,
        ) {
            Ok(authenticated) => authenticated,
            Err(_) => return -EPERM,
        };
    if crate::proc::initial_image::initial_image_terminally_closed_live_transaction_exact(
        target_pid,
        creator_pid,
        authority.root,
        abort_res.0,
        meta.generation,
    ) {
        crate::proc::initial_image::record_initial_image_closed_transaction_exact(authenticated);
        custody.commit_release();
        return 0;
    }
    if !crate::proc::initial_image::initial_image_creator_authorized_exact(
        target_pid,
        authority.root,
        creator_pid,
    ) {
        if crate::proc::initial_image::quarantine_initial_image_unknown_outcome(target_pid).is_err()
        {
            return -EBUSY;
        }
        crate::proc::poison_creation(target_pid);
        crate::proc::initial_image::record_initial_image_closed_transaction_exact(authenticated);
        custody.commit_release();
        return -EBUSY;
    }
    if crate::proc::initial_image::quarantine_initial_image_unknown_outcome(target_pid).is_err() {
        return -EBUSY;
    }
    crate::proc::poison_creation(target_pid);
    crate::proc::initial_image::record_initial_image_closed_transaction_exact(authenticated);
    custody.commit_release();
    0
}

fn sys_exo_abort_initial_image(pid: u64, authority_ptr: u64, receipt_ptr: u64) -> isize {
    use abi::errno::{EBUSY, EFAULT, EINVAL};
    use abi::proc::{ENV_ABORT_RECEIPT_VERSION_V1, EnvAbortReceiptV1};

    let receipt_size = core::mem::size_of::<EnvAbortReceiptV1>();
    if receipt_ptr == 0 || !validate_user_range(receipt_ptr, receipt_size) {
        return -EINVAL;
    }
    // Before any effect, with no lock held: wait for a writer (12-10).
    if crate::arch::aarch64::usermode::copy::prepare_unlocked_user_write(receipt_ptr, receipt_size)
        .is_err()
    {
        return -EFAULT;
    }
    let (target_pid, creator_pid, authority, abort_cap) =
        match read_initial_image_abort_authority(pid, authority_ptr) {
            Ok(values) => values,
            Err(error) => return error,
        };
    let (teardown, tombstone) = match abort_initial_image_transaction(
        target_pid,
        creator_pid,
        abort_cap,
        authority.root,
        true,
    ) {
        Ok(completed) => completed,
        Err(refusal) => {
            log_initial_image_abort_refusal("abort_syscall", target_pid, creator_pid, refusal);
            return -EBUSY;
        }
    };
    invalidate_context(target_pid);
    crate::sched::clear_pid_stats(target_pid);
    let receipt = EnvAbortReceiptV1 {
        version: ENV_ABORT_RECEIPT_VERSION_V1,
        pid: target_pid,
        root_res_id: crate::cap::resid::ResId::make(abi::proc::ENV_ROOT_RESOURCE_TYPE, target_pid)
            .0,
        shared_root_remaining: teardown.shared_root_remaining,
        root: teardown.root,
        unmapped_pages: teardown.unmapped_pages,
        unmapped_blocks: teardown.unmapped_blocks,
        expected_high_leaf_count: teardown.expected_high_leaf_count,
        cleared_high_leaf_count: teardown.cleared_high_leaf_count,
        proc_mem_removed: u8::from(teardown.proc_mem_removed),
        page_tables_reclaimed: u8::from(teardown.page_tables_reclaimed),
        reserved0: [0; 6],
    };
    tombstone
        .unwrap_or_else(|| crate::proc::proc_group_exit_preclaimed_fail_stop())
        .publish_target_absent(receipt);
    copy_initial_image_abort_target_absent_receipt(&authority, receipt_ptr, EFAULT)
}

/// Copy one already-produced TargetAbsent receipt under a linear registry
/// claim. The claim's Drop restores the exact receipt on copyout failure; ACK
/// is the only retirement path and therefore no retry can re-run teardown or
/// quarantine.
fn copy_initial_image_abort_target_absent_receipt(
    selector: &abi::proc::EnvAbortCapabilityV1,
    receipt_ptr: u64,
    copyout_errno: isize,
) -> isize {
    let delivery =
        match crate::proc::initial_image::claim_initial_image_abort_target_absent_delivery(selector)
        {
            Ok(delivery) => delivery,
            Err(_) => {
                crate::serial_println!(
                    "[EXO][INITIAL_IMAGE_ABORT] refused site=receipt_delivery target={} creator={} reason=receipt_delivery_unclaimed closure=target_absent role=initial_image_abort_refusal acceptance_eligible=0 direct_merge=0 release_proof=0",
                    selector.target_pid,
                    selector.creator_pid
                );
                return -abi::errno::EBUSY;
            }
        };
    let receipt = delivery.receipt();
    let bytes = unsafe {
        core::slice::from_raw_parts(
            (&receipt as *const abi::proc::EnvAbortReceiptV1).cast::<u8>(),
            core::mem::size_of::<abi::proc::EnvAbortReceiptV1>(),
        )
    };
    if copy_bytes_to_user(receipt_ptr, bytes).is_err() {
        return -copyout_errno;
    }
    delivery.acknowledge_delivery();
    0
}

/// Authenticated replay for a successful abort whose original receipt copyout
/// faulted. A confirmed retained tombstone returns EAGAIN when this copyout is
/// still unavailable so libOS can transfer the selector to its bounded cleanup
/// ledger without re-quarantining the already-absent target.
fn sys_exo_abort_initial_image_reconcile(pid: u64, authority_ptr: u64, receipt_ptr: u64) -> isize {
    use abi::errno::{EAGAIN, EBUSY};

    let (_target_pid, _creator_pid, selector, _abort_cap) =
        match read_initial_image_abort_authority(pid, authority_ptr) {
            Ok(values) => values,
            Err(error) => return error,
        };
    if !crate::proc::initial_image::initial_image_abort_target_absent_replay_pending_exact(
        &selector,
    ) {
        return -EBUSY;
    }
    let receipt_size = core::mem::size_of::<abi::proc::EnvAbortReceiptV1>();
    if receipt_ptr == 0
        || !validate_user_range(receipt_ptr, receipt_size)
        || prefault_user_write_range(receipt_ptr, receipt_size).is_err()
    {
        return -EAGAIN;
    }
    copy_initial_image_abort_target_absent_receipt(&selector, receipt_ptr, EAGAIN)
}

fn sys_exo_commit_initial_image_v2(
    request_ptr: u64,
    request_size: u64,
    arg2: u64,
    arg3: u64,
    arg4: u64,
    arg5: u64,
) -> isize {
    use abi::errno::{EINVAL, EPERM};
    use abi::execution_lifecycle::{
        EXECUTION_INITIAL_IMAGE_COMMIT_REQUEST_SIZE_V2, ExecutionInitialImageCommitRequestV2,
    };

    if request_size != u64::from(EXECUTION_INITIAL_IMAGE_COMMIT_REQUEST_SIZE_V2)
        || arg2 != 0
        || arg3 != 0
        || arg4 != 0
        || arg5 != 0
        || request_ptr == 0
        || !validate_user_range(
            request_ptr,
            usize::from(EXECUTION_INITIAL_IMAGE_COMMIT_REQUEST_SIZE_V2),
        )
    {
        return -EINVAL;
    }
    let mut raw = [0u8; core::mem::size_of::<ExecutionInitialImageCommitRequestV2>()];
    if copy_unlocked_from_user(request_ptr, &mut raw).is_err() {
        return -EINVAL;
    }
    let request = unsafe {
        core::ptr::read_unaligned(raw.as_ptr().cast::<ExecutionInitialImageCommitRequestV2>())
    };
    if abi::execution_lifecycle::validate_execution_initial_image_commit_request_v2(&request)
        .is_err()
    {
        return -EINVAL;
    }
    let Some(creator_pid) = crate::proc::current_pid() else {
        return -EPERM;
    };
    if request.abort_capability.creator_pid != creator_pid
        || request.abort_capability.target_pid == creator_pid
    {
        return -EPERM;
    }
    match commit_initial_image_transaction(
        request.abort_capability.target_pid,
        creator_pid,
        request.abort_capability.token,
        request.abort_capability.root,
        InitialImageCommitAdmissionV1::EndpointBound(request.permit),
    ) {
        Ok(()) => 0,
        Err(()) => -abi::errno::EBUSY,
    }
}

fn sys_exo_commit_local_initial_image(
    request_ptr: u64,
    request_size: u64,
    arg2: u64,
    arg3: u64,
    arg4: u64,
    arg5: u64,
) -> isize {
    use abi::errno::{EINVAL, EPERM};
    use abi::execution_lifecycle::{
        EXECUTION_LOCAL_INITIAL_IMAGE_COMMIT_KIND_BOOTSTRAP_SERVICE_V1,
        EXECUTION_LOCAL_INITIAL_IMAGE_COMMIT_KIND_DYNAMIC_LOCAL_DIRECT_V1,
        EXECUTION_LOCAL_INITIAL_IMAGE_COMMIT_REQUEST_SIZE_V1,
        ExecutionLocalInitialImageCommitRequestV1,
    };

    if request_size != u64::from(EXECUTION_LOCAL_INITIAL_IMAGE_COMMIT_REQUEST_SIZE_V1)
        || arg2 != 0
        || arg3 != 0
        || arg4 != 0
        || arg5 != 0
        || request_ptr == 0
        || !validate_user_range(
            request_ptr,
            usize::from(EXECUTION_LOCAL_INITIAL_IMAGE_COMMIT_REQUEST_SIZE_V1),
        )
    {
        return -EINVAL;
    }
    let mut raw = [0u8; core::mem::size_of::<ExecutionLocalInitialImageCommitRequestV1>()];
    if copy_unlocked_from_user(request_ptr, &mut raw).is_err() {
        return -EINVAL;
    }
    let request = unsafe {
        core::ptr::read_unaligned(
            raw.as_ptr()
                .cast::<ExecutionLocalInitialImageCommitRequestV1>(),
        )
    };
    if abi::execution_lifecycle::validate_execution_local_initial_image_commit_request_v1(&request)
        .is_err()
    {
        return -EINVAL;
    }
    let Some(creator_pid) = crate::proc::current_pid() else {
        return -EPERM;
    };
    if request.abort_capability.creator_pid != creator_pid
        || request.abort_capability.target_pid == creator_pid
    {
        return -EPERM;
    }
    let admission = match request.kind {
        EXECUTION_LOCAL_INITIAL_IMAGE_COMMIT_KIND_DYNAMIC_LOCAL_DIRECT_V1 => {
            InitialImageCommitAdmissionV1::LocalDirect {
                admission_generation: request.admission_generation,
            }
        }
        EXECUTION_LOCAL_INITIAL_IMAGE_COMMIT_KIND_BOOTSTRAP_SERVICE_V1 => {
            InitialImageCommitAdmissionV1::Bootstrap {
                admission_generation: request.admission_generation,
            }
        }
        _ => return -EINVAL,
    };
    match commit_initial_image_transaction(
        request.abort_capability.target_pid,
        creator_pid,
        request.abort_capability.token,
        request.abort_capability.root,
        admission,
    ) {
        Ok(()) => 0,
        Err(()) => {
            if let InitialImageCommitAdmissionV1::Bootstrap {
                admission_generation,
            } = admission
            {
                use abi::image_replacement_timing::{
                    InitialRunCommitFailureReason as R, InitialRunCommitFailureRecord as Record,
                    InitialRunCommitFailureSite as S,
                };
                crate::proc::image_replacement_observer::timing::initial_run_commit_failure(
                    Record {
                        core: crate::arch::aarch64::cpu::current_core_id() as u32,
                        creator_pid,
                        target_pid: request.abort_capability.target_pid,
                        root: request.abort_capability.root,
                        admission_generation,
                        site: S::UnclassifiedLocalSyscall,
                        reason: R::Unclassified,
                        authenticated_owner: false,
                        reported_pid: None,
                        detail: None,
                        subreason: None,
                        rejected_core: None,
                    },
                );
            }
            -abi::errno::EBUSY
        }
    }
}
