#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct X86ResumeContextV1 {
    pub sequence: u64,
    pub entry: u64,
    pub stack: u64,
    pub target: crate::arch::x86_64::execution::X86ExecutionTargetIdentityV1,
}

#[must_use = "resume context claim must remain live through execution publication"]
pub struct X86ResumeContextClaimV1 {
    context: X86ResumeContextV1,
    active: bool,
}

impl core::ops::Deref for X86ResumeContextClaimV1 {
    type Target = X86ResumeContextV1;

    fn deref(&self) -> &Self::Target {
        &self.context
    }
}

impl X86ResumeContextClaimV1 {
    pub fn revalidate(&self) -> bool {
        self.active
            && RESUME_CONTEXT_SEQUENCE.load(AtomicOrdering::Acquire) == self.context.sequence
    }
}

impl Drop for X86ResumeContextClaimV1 {
    fn drop(&mut self) {
        if self.active {
            let previous = RESUME_CONTEXT_READERS.fetch_sub(1, AtomicOrdering::Release);
            if previous == 0 {
                crate::stop::kernel_stop(
                    abi::stop_record::StopClass::Invariant,
                    crate::stop::PlatformStopReason::X86ResumeContextReaders,
                    &[],
                );
            }
            self.active = false;
        }
    }
}

pub(super) fn sys_exo_set_resume(
    entry: usize,
    stack: usize,
    _: usize,
    _: usize,
    _: usize,
    _: usize,
) -> usize {
    // NOTE: 現行の exokernel では「親へ戻る resume 先」は DisplayOS のみが管理する。
    // StorageOS 等が resume を上書きすると scheduler handoff/#PF 復帰が誤って StorageOS の CR3/entry に飛び、
    // DisplayOS が停止して Mount まで到達できなくなるため、非 DisplayOS の更新は無視する。
    let Ok(current_claim) = crate::arch::x86_64::execution::borrow_current_execution_v1() else {
        return (-EPERM) as usize;
    };
    let current = current_claim.observation();
    if current.pid != crate::storage::DISPLAYOS_PID
        || current.state
            != crate::arch::x86_64::execution::X86CurrentExecutionStateV1::Stable
        || current.root == 0
        || current.root_incarnation == 0
        || current.address_revision == 0
        || entry == 0
        || stack == 0
    {
        let count = SET_RESUME_IGNORE_LOG_COUNT.fetch_add(1, AtomicOrdering::Relaxed);
        if count < SET_RESUME_IGNORE_LOG_LIMIT {
            crate::serial_println!(
                "[SCHED][HANDOFF][set_resume] ignore pid={} entry=0x{:x} stack=0x{:x}",
                current.pid,
                entry,
                stack
            );
        }
        return (-EPERM) as usize;
    }
    // 復帰スタック帯の封印サイズを DisplayOS 側の実バッファ長に合わせる（16ページ=64KiB）
    // stack は帯の最上位（top-of-stack）なので、下位 seal_len を範囲としてシール
    {
        // DisplayOS の RESUME_STACK_SIZE (256 KiB) と同じ値で封印する。
        // 変更時は双方を同期させること。
        let pages: u64 = 64; // 64 * 4KiB = 256KiB
        let seal_len = pages * 4096u64;
        let top = (stack as u64) & !0xFu64; // 16B整列を維持
        let base = top.saturating_sub(seal_len) & !0xFFFu64; // ページ境界
        if crate::exo::va_seal_current(base, seal_len).is_err() {
            return (-EACCES) as usize;
        }
        if handoff_log_should_emit(HandoffLogKind::Seal, base) {
            crate::serial_println!(
                "[SEAL] resume stack band sealed: base=0x{:x} len=0x{:x}",
                base,
                seal_len
            );
        }
    }

    let sequence = RESUME_CONTEXT_SEQUENCE.load(AtomicOrdering::Acquire);
    if sequence & 1 != 0 || sequence > u64::MAX - 3 {
        return (-EBUSY) as usize;
    }
    let installing = sequence + 1;
    let published = sequence + 2;
    if RESUME_CONTEXT_SEQUENCE
        .compare_exchange(
            sequence,
            installing,
            AtomicOrdering::AcqRel,
            AtomicOrdering::Acquire,
        )
        .is_err()
    {
        return (-EBUSY) as usize;
    }
    // Readers increment before rechecking the even sequence. Once the writer
    // owns the odd sequence, no new reader can enter; pre-existing readers
    // must drain before the tuple may be replaced.
    if RESUME_CONTEXT_READERS.load(AtomicOrdering::Acquire) != 0
        || !current_claim.revalidate()
    {
        RESUME_CONTEXT_SEQUENCE.store(sequence, AtomicOrdering::Release);
        return (-EBUSY) as usize;
    }
    RESUME_ENTRY.store(entry as u64, AtomicOrdering::Relaxed);
    RESUME_STACK.store(stack as u64, AtomicOrdering::Relaxed);
    RESUME_CR3.store(current.root, AtomicOrdering::Relaxed);
    RESUME_ROOT_INCARNATION.store(current.root_incarnation, AtomicOrdering::Relaxed);
    RESUME_ADDRESS_REVISION.store(current.address_revision, AtomicOrdering::Relaxed);
    RESUME_CONTEXT_SEQUENCE.store(published, AtomicOrdering::Release);
    let count = SET_RESUME_LOG_COUNT.fetch_add(1, AtomicOrdering::Relaxed);
    if count < SET_RESUME_LOG_LIMIT {
        crate::serial_println!(
            "[SCHED][HANDOFF][set_resume] seq={} entry=0x{:x} stack=0x{:x} cr3=0x{:x}",
            published,
            entry,
            stack,
            current.root
        );
    }
    0
}

pub(super) fn sys_sched_pull_next(
    _: usize,
    _: usize,
    _: usize,
    _: usize,
    _: usize,
    _: usize,
) -> usize {
    (-abi::errno::ENOSYS) as usize
}

fn resolve_target_pid(pid: usize) -> Option<u32> {
    if pid == 0 {
        crate::proc::current_pid()
    } else if pid <= u32::MAX as usize {
        Some(pid as u32)
    } else {
        None
    }
}

fn update_proc_control_exit(target_pid: u32, status: i32) {
    let boot_info = match crate::BOOT_INFO.get() {
        Some(info) => info,
        None => return,
    };
    let phys_off = VirtAddr::new(boot_info.physical_memory_offset);
    let target_cr3 = {
        let table = crate::proc::PROC_TABLE.lock();
        table
            .get_opt(target_pid)
            .map(|entry| entry.cr3_phys)
            .filter(|cr3| *cr3 != 0)
    };
    let Some(target_cr3) = target_cr3 else {
        return;
    };
    let target_root = PhysAddr::new(target_cr3);

    let mut raw = [0u8; core::mem::size_of::<ProcControlPageV1>()];
    if copy_bytes_from_user_at(
        phys_off,
        target_root,
        PROC_CONTROL_UVA as usize,
        0,
        &mut raw,
    )
    .is_err()
    {
        return;
    }
    let mut ctrl = unsafe { core::ptr::read_unaligned(raw.as_ptr() as *const ProcControlPageV1) };
    if ctrl.magic != PROC_CONTROL_MAGIC || ctrl.version != PROC_CONTROL_VERSION {
        return;
    }

    ctrl.exit_status = status;
    ctrl.exit_seq = ctrl.exit_seq.wrapping_add(1);
    ctrl.flags |= PROC_CONTROL_FLAG_EXITED;

    let bytes = unsafe {
        core::slice::from_raw_parts(
            (&ctrl as *const ProcControlPageV1).cast::<u8>(),
            core::mem::size_of::<ProcControlPageV1>(),
        )
    };
    if copy_bytes_to_user_at(phys_off, target_root, PROC_CONTROL_UVA as usize, 0, bytes).is_err() {
        return;
    }

    let cap = crate::cap::Capability {
        res_id: ctrl.doorbell_res_id,
        rights: ctrl.doorbell_rights,
        mac: ctrl.doorbell_mac,
    };
    if !crate::cap::verify(&cap) {
        return;
    }
    if (cap.rights & RIGHT_W) == 0 {
        return;
    }
    let ty = (cap.res_id >> 28) & 0xF;
    if ty != crate::event::tx::EVENT_TX_RESOURCE_TYPE as u32 {
        return;
    }
    let event_id = cap.res_id & 0x0FFF_FFFF;
    let _ = crate::event::tx::signal_event(event_id);
}

pub(super) fn sys_exo_sched_config_set(
    pid: usize,
    cfg_ptr: usize,
    cfg_len: usize,
    _: usize,
    _: usize,
    _: usize,
) -> usize {
    if cfg_ptr == 0 || cfg_len < core::mem::size_of::<ProcSchedConfigV1>() {
        return (-EINVAL) as usize;
    }
    let Some(target_pid) = resolve_target_pid(pid) else {
        return (-ESRCH) as usize;
    };
    let boot_info = match crate::BOOT_INFO.get() {
        Some(info) => info,
        None => return (-EINVAL) as usize,
    };
    let phys_off = VirtAddr::new(boot_info.physical_memory_offset);
    let (parent_cr3_frame, _) = x86_64::registers::control::Cr3::read();
    let parent_cr3 = parent_cr3_frame.start_address();
    let mut raw = [0u8; core::mem::size_of::<ProcSchedConfigV1>()];
    if copy_from_parent_uva(parent_cr3, phys_off, cfg_ptr, &mut raw).is_err() {
        return (-EINVAL) as usize;
    }
    let req = unsafe { core::ptr::read_unaligned(raw.as_ptr() as *const ProcSchedConfigV1) };
    match crate::sched::config::set_config(target_pid, &req) {
        Ok(()) => 0,
        Err(crate::sched::config::Error::InvalidPid) => (-ESRCH) as usize,
        Err(crate::sched::config::Error::InvalidMask) => (-EINVAL) as usize,
        Err(crate::sched::config::Error::InvalidPolicy) => (-EINVAL) as usize,
        Err(crate::sched::config::Error::InvalidVersion) => (-EINVAL) as usize,
    }
}

pub(super) fn sys_exo_sched_config_get(
    pid: usize,
    out_ptr: usize,
    out_len: usize,
    _: usize,
    _: usize,
    _: usize,
) -> usize {
    if out_ptr == 0 || out_len < core::mem::size_of::<ProcSchedConfigV1>() {
        return (-EINVAL) as usize;
    }
    let Some(target_pid) = resolve_target_pid(pid) else {
        return (-ESRCH) as usize;
    };
    let mut cfg = ProcSchedConfigV1::default();
    if let Err(err) = crate::sched::config::get_config(target_pid, &mut cfg) {
        return match err {
            crate::sched::config::Error::InvalidPid => (-ESRCH) as usize,
            crate::sched::config::Error::InvalidMask => (-EINVAL) as usize,
            crate::sched::config::Error::InvalidPolicy => (-EINVAL) as usize,
            crate::sched::config::Error::InvalidVersion => (-EINVAL) as usize,
        };
    }
    let boot_info = match crate::BOOT_INFO.get() {
        Some(info) => info,
        None => return (-EINVAL) as usize,
    };
    let phys_off = VirtAddr::new(boot_info.physical_memory_offset);
    let bytes = unsafe {
        core::slice::from_raw_parts(
            &cfg as *const ProcSchedConfigV1 as *const u8,
            core::mem::size_of::<ProcSchedConfigV1>(),
        )
    };
    if copy_bytes_to_user(phys_off, out_ptr, 0, bytes).is_err() {
        return (-EINVAL) as usize;
    }
    0
}

pub(super) fn sys_exo_sched_affinity_set(
    pid: usize,
    cfg_ptr: usize,
    cfg_len: usize,
    _: usize,
    _: usize,
    _: usize,
) -> usize {
    if cfg_ptr == 0 || cfg_len < core::mem::size_of::<ProcSchedAffinityV1>() {
        return (-EINVAL) as usize;
    }
    let Some(target_pid) = resolve_target_pid(pid) else {
        return (-ESRCH) as usize;
    };
    let boot_info = match crate::BOOT_INFO.get() {
        Some(info) => info,
        None => return (-EINVAL) as usize,
    };
    let phys_off = VirtAddr::new(boot_info.physical_memory_offset);
    let (parent_cr3_frame, _) = x86_64::registers::control::Cr3::read();
    let parent_cr3 = parent_cr3_frame.start_address();
    let mut raw = [0u8; core::mem::size_of::<ProcSchedAffinityV1>()];
    if copy_from_parent_uva(parent_cr3, phys_off, cfg_ptr, &mut raw).is_err() {
        return (-EINVAL) as usize;
    }
    let req = unsafe { core::ptr::read_unaligned(raw.as_ptr() as *const ProcSchedAffinityV1) };
    match crate::sched::config::set_affinity(target_pid, &req) {
        Ok(()) => 0,
        Err(crate::sched::config::Error::InvalidPid) => (-ESRCH) as usize,
        Err(crate::sched::config::Error::InvalidMask) => (-EINVAL) as usize,
        Err(crate::sched::config::Error::InvalidPolicy) => (-EINVAL) as usize,
        Err(crate::sched::config::Error::InvalidVersion) => (-EINVAL) as usize,
    }
}

pub(super) fn sys_exo_sched_affinity_get(
    pid: usize,
    out_ptr: usize,
    out_len: usize,
    _: usize,
    _: usize,
    _: usize,
) -> usize {
    if out_ptr == 0 || out_len < core::mem::size_of::<ProcSchedAffinityV1>() {
        return (-EINVAL) as usize;
    }
    let Some(target_pid) = resolve_target_pid(pid) else {
        return (-ESRCH) as usize;
    };
    let mut cfg = ProcSchedAffinityV1::default();
    if let Err(err) = crate::sched::config::get_affinity(target_pid, &mut cfg) {
        return match err {
            crate::sched::config::Error::InvalidPid => (-ESRCH) as usize,
            crate::sched::config::Error::InvalidMask => (-EINVAL) as usize,
            crate::sched::config::Error::InvalidPolicy => (-EINVAL) as usize,
            crate::sched::config::Error::InvalidVersion => (-EINVAL) as usize,
        };
    }
    let boot_info = match crate::BOOT_INFO.get() {
        Some(info) => info,
        None => return (-EINVAL) as usize,
    };
    let phys_off = VirtAddr::new(boot_info.physical_memory_offset);
    let bytes = unsafe {
        core::slice::from_raw_parts(
            &cfg as *const ProcSchedAffinityV1 as *const u8,
            core::mem::size_of::<ProcSchedAffinityV1>(),
        )
    };
    if copy_bytes_to_user(phys_off, out_ptr, 0, bytes).is_err() {
        return (-EINVAL) as usize;
    }
    0
}

pub(super) fn sys_exo_irq_affinity_set(
    irq_line: usize,
    cfg_ptr: usize,
    cfg_len: usize,
    _: usize,
    _: usize,
    _: usize,
) -> usize {
    use crate::arch::x86_64::apic::ioapic;
    use abi::errno::{EBUSY, EINVAL, EPERM};
    use abi::event::IrqAffinityV1;

    if cfg_ptr == 0 || cfg_len < core::mem::size_of::<IrqAffinityV1>() {
        return (-EINVAL) as usize;
    }
    let irq_line = irq_line as u32;
    if !crate::event::is_valid_irq_line(irq_line) {
        return (-EINVAL) as usize;
    }
    let Some(owner_pid) = crate::proc::current_pid() else {
        return (-EPERM) as usize;
    };
    if !crate::event::is_irq_owner(owner_pid, irq_line) {
        return (-EPERM) as usize;
    }
    let boot_info = match crate::BOOT_INFO.get() {
        Some(info) => info,
        None => return (-EINVAL) as usize,
    };
    let phys_off = VirtAddr::new(boot_info.physical_memory_offset);
    let (parent_cr3_frame, _) = x86_64::registers::control::Cr3::read();
    let parent_cr3 = parent_cr3_frame.start_address();
    let mut raw = [0u8; core::mem::size_of::<IrqAffinityV1>()];
    if copy_from_parent_uva(parent_cr3, phys_off, cfg_ptr, &mut raw).is_err() {
        return (-EINVAL) as usize;
    }
    let req = unsafe { core::ptr::read_unaligned(raw.as_ptr() as *const IrqAffinityV1) };
    if req.version != abi::event::IRQ_AFFINITY_VERSION_V1 {
        return (-EINVAL) as usize;
    }
    let online = crate::sched::arch::online_cpu_bitmap();
    let mask = req.mask & online;
    if mask == 0 {
        return (-EINVAL) as usize;
    }
    let core_id = mask.trailing_zeros() as u8;
    let apic_id = core_id;
    let irq_u8 = irq_line as u8;
    let vector = PIC_1_OFFSET + irq_u8;
    if !crate::event::set_irq_affinity_mask(owner_pid, irq_line, mask) {
        return (-EBUSY) as usize;
    }
    x86_64::instructions::interrupts::without_interrupts(|| {
        ioapic::set_irq_vector(irq_u8, vector, apic_id);
    });
    crate::serial_println!(
        "[IRQ] affinity set irq={} mask=0x{:x} core={}",
        irq_line,
        mask,
        core_id
    );
    0
}

pub(super) fn sys_exo_irq_affinity_get(
    irq_line: usize,
    out_ptr: usize,
    out_len: usize,
    _: usize,
    _: usize,
    _: usize,
) -> usize {
    use abi::errno::EINVAL;
    use abi::event::IrqAffinityV1;

    if out_ptr == 0 || out_len < core::mem::size_of::<IrqAffinityV1>() {
        return (-EINVAL) as usize;
    }
    let irq_line = irq_line as u32;
    if !crate::event::is_valid_irq_line(irq_line) {
        return (-EINVAL) as usize;
    }
    let mask = crate::event::irq_affinity_mask(irq_line);
    let cfg = IrqAffinityV1 {
        version: abi::event::IRQ_AFFINITY_VERSION_V1,
        mask,
        reserved: 0,
    };
    let boot_info = match crate::BOOT_INFO.get() {
        Some(info) => info,
        None => return (-EINVAL) as usize,
    };
    let phys_off = VirtAddr::new(boot_info.physical_memory_offset);
    let bytes = unsafe {
        core::slice::from_raw_parts(
            &cfg as *const IrqAffinityV1 as *const u8,
            core::mem::size_of::<IrqAffinityV1>(),
        )
    };
    if copy_bytes_to_user(phys_off, out_ptr, 0, bytes).is_err() {
        return (-EINVAL) as usize;
    }
    0
}

pub(super) fn sys_sched_reservation_create(
    spec_ptr: usize,
    spec_len: usize,
    out_ptr: usize,
    out_len: usize,
    _: usize,
    _: usize,
) -> usize {
    if spec_ptr == 0 || out_ptr == 0 {
        return (-EINVAL) as usize;
    }
    if spec_len < core::mem::size_of::<abi::sched::SchedReservationV1>()
        || out_len < core::mem::size_of::<crate::cap::Capability>()
    {
        return (-EINVAL) as usize;
    }
    let Some(owner_pid) = crate::proc::current_pid() else {
        return (-EPERM) as usize;
    };
    let boot_info = match crate::BOOT_INFO.get() {
        Some(info) => info,
        None => return (-EINVAL) as usize,
    };
    let phys_off = VirtAddr::new(boot_info.physical_memory_offset);
    let mut raw = [0u8; core::mem::size_of::<abi::sched::SchedReservationV1>()];
    if copy_bytes_from_user(phys_off, spec_ptr, 0, &mut raw).is_err() {
        return (-EINVAL) as usize;
    }
    let spec =
        unsafe { core::ptr::read_unaligned(raw.as_ptr() as *const abi::sched::SchedReservationV1) };
    match crate::sched::reservation::create(owner_pid, &spec) {
        Ok(cap) => {
            let bytes = unsafe {
                core::slice::from_raw_parts(
                    &cap as *const crate::cap::Capability as *const u8,
                    core::mem::size_of::<crate::cap::Capability>(),
                )
            };
            if copy_bytes_to_user(phys_off, out_ptr, 0, bytes).is_err() {
                return (-EINVAL) as usize;
            }
            0
        }
        Err(err) => crate::sched::reservation::errno_from(err) as usize,
    }
}

pub(super) fn sys_sched_reservation_update(
    cap_ptr: usize,
    spec_ptr: usize,
    spec_len: usize,
    _: usize,
    _: usize,
    _: usize,
) -> usize {
    if cap_ptr == 0 || spec_ptr == 0 {
        return (-EINVAL) as usize;
    }
    if spec_len < core::mem::size_of::<abi::sched::SchedReservationV1>() {
        return (-EINVAL) as usize;
    }
    let Some(owner_pid) = crate::proc::current_pid() else {
        return (-EPERM) as usize;
    };
    let boot_info = match crate::BOOT_INFO.get() {
        Some(info) => info,
        None => return (-EINVAL) as usize,
    };
    let phys_off = VirtAddr::new(boot_info.physical_memory_offset);
    let mut cap_raw = [0u8; core::mem::size_of::<crate::cap::Capability>()];
    if copy_bytes_from_user(phys_off, cap_ptr, 0, &mut cap_raw).is_err() {
        return (-EINVAL) as usize;
    }
    let cap =
        unsafe { core::ptr::read_unaligned(cap_raw.as_ptr() as *const crate::cap::Capability) };
    if !crate::cap::verify(&cap) {
        return (-EPERM) as usize;
    }
    let rights = crate::cap::Rights::from_bits_truncate(cap.rights);
    if !rights.contains(crate::cap::Rights::W) {
        return (-EPERM) as usize;
    }
    let mut spec_raw = [0u8; core::mem::size_of::<abi::sched::SchedReservationV1>()];
    if copy_bytes_from_user(phys_off, spec_ptr, 0, &mut spec_raw).is_err() {
        return (-EINVAL) as usize;
    }
    let spec = unsafe {
        core::ptr::read_unaligned(spec_raw.as_ptr() as *const abi::sched::SchedReservationV1)
    };
    match crate::sched::reservation::update(owner_pid, &cap, &spec) {
        Ok(()) => 0,
        Err(err) => crate::sched::reservation::errno_from(err) as usize,
    }
}

pub(super) fn sys_sched_reservation_attach(
    cap_ptr: usize,
    pid: usize,
    _: usize,
    _: usize,
    _: usize,
    _: usize,
) -> usize {
    if cap_ptr == 0 {
        return (-EINVAL) as usize;
    }
    let Ok(target_pid) = u32::try_from(pid) else {
        return (-EINVAL) as usize;
    };
    let Some(owner_pid) = crate::proc::current_pid() else {
        return (-EPERM) as usize;
    };
    let boot_info = match crate::BOOT_INFO.get() {
        Some(info) => info,
        None => return (-EINVAL) as usize,
    };
    let phys_off = VirtAddr::new(boot_info.physical_memory_offset);
    let mut cap_raw = [0u8; core::mem::size_of::<crate::cap::Capability>()];
    if copy_bytes_from_user(phys_off, cap_ptr, 0, &mut cap_raw).is_err() {
        return (-EINVAL) as usize;
    }
    let cap =
        unsafe { core::ptr::read_unaligned(cap_raw.as_ptr() as *const crate::cap::Capability) };
    if !crate::cap::verify(&cap) {
        return (-EPERM) as usize;
    }
    let rights = crate::cap::Rights::from_bits_truncate(cap.rights);
    if !rights.contains(crate::cap::Rights::W) {
        return (-EPERM) as usize;
    }
    match crate::sched::reservation::attach(owner_pid, &cap, target_pid) {
        Ok(()) => 0,
        Err(err) => crate::sched::reservation::errno_from(err) as usize,
    }
}

pub(super) fn sys_sched_reservation_stats(
    cap_ptr: usize,
    out_ptr: usize,
    out_len: usize,
    _: usize,
    _: usize,
    _: usize,
) -> usize {
    if cap_ptr == 0 || out_ptr == 0 {
        return (-EINVAL) as usize;
    }
    if out_len < core::mem::size_of::<abi::sched::SchedReservationStatsV1>() {
        return (-EINVAL) as usize;
    }
    let Some(owner_pid) = crate::proc::current_pid() else {
        return (-EPERM) as usize;
    };
    let boot_info = match crate::BOOT_INFO.get() {
        Some(info) => info,
        None => return (-EINVAL) as usize,
    };
    let phys_off = VirtAddr::new(boot_info.physical_memory_offset);
    let mut cap_raw = [0u8; core::mem::size_of::<crate::cap::Capability>()];
    if copy_bytes_from_user(phys_off, cap_ptr, 0, &mut cap_raw).is_err() {
        return (-EINVAL) as usize;
    }
    let cap =
        unsafe { core::ptr::read_unaligned(cap_raw.as_ptr() as *const crate::cap::Capability) };
    if !crate::cap::verify(&cap) {
        return (-EPERM) as usize;
    }
    let rights = crate::cap::Rights::from_bits_truncate(cap.rights);
    if !rights.contains(crate::cap::Rights::R) {
        return (-EPERM) as usize;
    }
    match crate::sched::reservation::stats(owner_pid, &cap) {
        Ok(stats) => {
            let bytes = unsafe {
                core::slice::from_raw_parts(
                    &stats as *const abi::sched::SchedReservationStatsV1 as *const u8,
                    core::mem::size_of::<abi::sched::SchedReservationStatsV1>(),
                )
            };
            if copy_bytes_to_user(phys_off, out_ptr, 0, bytes).is_err() {
                return (-EINVAL) as usize;
            }
            0
        }
        Err(err) => crate::sched::reservation::errno_from(err) as usize,
    }
}

// ---- Export minimal getters for resume context (used by #PF handler) ----
pub fn get_resume_context() -> Option<X86ResumeContextClaimV1> {
    const MAX_READ_ATTEMPTS: usize = 8;
    for _ in 0..MAX_READ_ATTEMPTS {
        let before = RESUME_CONTEXT_SEQUENCE.load(AtomicOrdering::Acquire);
        if before == 0 || before & 1 != 0 {
            core::hint::spin_loop();
            continue;
        }
        let previous = RESUME_CONTEXT_READERS.fetch_add(1, AtomicOrdering::Acquire);
        if previous == u32::MAX {
            RESUME_CONTEXT_READERS.fetch_sub(1, AtomicOrdering::Release);
            return None;
        }
        if RESUME_CONTEXT_SEQUENCE.load(AtomicOrdering::Acquire) != before {
            RESUME_CONTEXT_READERS.fetch_sub(1, AtomicOrdering::Release);
            core::hint::spin_loop();
            continue;
        }
        let entry = RESUME_ENTRY.load(AtomicOrdering::Relaxed);
        let stack = RESUME_STACK.load(AtomicOrdering::Relaxed);
        let root = RESUME_CR3.load(AtomicOrdering::Relaxed);
        let root_incarnation = RESUME_ROOT_INCARNATION.load(AtomicOrdering::Relaxed);
        let address_revision = RESUME_ADDRESS_REVISION.load(AtomicOrdering::Relaxed);
        let after = RESUME_CONTEXT_SEQUENCE.load(AtomicOrdering::Acquire);
        if before == after {
            if entry == 0
                || stack == 0
                || root == 0
                || root_incarnation == 0
                || address_revision == 0
            {
                RESUME_CONTEXT_READERS.fetch_sub(1, AtomicOrdering::Release);
                return None;
            }
            return Some(X86ResumeContextClaimV1 {
                context: X86ResumeContextV1 {
                    sequence: before,
                    entry,
                    stack,
                    target: crate::arch::x86_64::execution::X86ExecutionTargetIdentityV1 {
                        pid: crate::storage::DISPLAYOS_PID,
                        root,
                        root_incarnation,
                        address_revision,
                    },
                },
                active: true,
            });
        }
        RESUME_CONTEXT_READERS.fetch_sub(1, AtomicOrdering::Release);
        core::hint::spin_loop();
    }
    None
}
