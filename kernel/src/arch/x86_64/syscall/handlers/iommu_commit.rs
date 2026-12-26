pub(super) fn sys_exo_event_create(
    out_ptr: usize,
    rate: usize,
    burst: usize,
    target_pid: usize,
    flags: usize,
    _: usize,
) -> usize {
    use abi::capability::CapabilityDomain;
    use abi::errno::{EBUSY, EINVAL, EPERM};
    use x86_64::VirtAddr;

    if out_ptr == 0
        || flags != 0
        || out_ptr
            .checked_add(core::mem::size_of::<crate::cap::Capability>())
            .is_none()
    {
        return (-EINVAL) as usize;
    }

    let Ok(rate) = u32::try_from(rate) else {
        return (-EINVAL) as usize;
    };
    let Ok(burst) = u32::try_from(burst) else {
        return (-EINVAL) as usize;
    };
    let Ok(target_pid) = u32::try_from(target_pid) else {
        return (-EINVAL) as usize;
    };

    let Some(owner_pid) = crate::proc::current_pid() else {
        return (-EPERM) as usize;
    };
    let boot = match crate::BOOT_INFO.get() {
        Some(info) => info,
        None => return (-EINVAL) as usize,
    };
    let phys_off = VirtAddr::new(boot.physical_memory_offset);
    let (root, _) = x86_64::registers::control::Cr3::read();
    let user_output = match crate::arch::x86_64::paging::prepare_user_write_at_checked(
        root.start_address(),
        phys_off,
        out_ptr,
        core::mem::size_of::<crate::cap::Capability>(),
    ) {
        Ok(output) => output,
        Err(()) => return (-EINVAL) as usize,
    };
    let creation = match crate::event::tx::prepare_create_event(owner_pid, rate, burst, target_pid)
    {
        Ok(v) => v,
        Err(crate::event::tx::EventTxError::Invalid) => return (-EINVAL) as usize,
        Err(crate::event::tx::EventTxError::Perm) => return (-EPERM) as usize,
        Err(crate::event::tx::EventTxError::Busy) => return (-EBUSY) as usize,
        Err(crate::event::tx::EventTxError::NotFound) => return (-EINVAL) as usize,
    };
    let cap = creation.capability();

    let binding = crate::namespace::binding_or_unbound(owner_pid);
    let publication = match crate::cap::table::insert_with_publication_custody(
        owner_pid,
        cap,
        binding.pid,
        CapabilityDomain::PID,
        true,
    ) {
        Ok(publication) => publication,
        Err(_) => return (-EBUSY) as usize,
    };
    let creation = creation.compose_capability_publication(publication);

    let bytes = unsafe {
        core::slice::from_raw_parts(
            &cap as *const crate::cap::Capability as *const u8,
            core::mem::size_of::<crate::cap::Capability>(),
        )
    };
    if user_output.copy_exact(bytes).is_err() {
        return (-EINVAL) as usize;
    }
    creation.commit_infallible();

    0
}

pub(super) fn sys_exo_event_signal(
    cap_ptr: usize,
    flags: usize,
    _: usize,
    _: usize,
    _: usize,
    _: usize,
) -> usize {
    use abi::errno::{EINVAL, ENOENT, EPERM};
    use x86_64::VirtAddr;

    if cap_ptr == 0 || flags != 0 {
        return (-EINVAL) as usize;
    }

    let boot = match crate::BOOT_INFO.get() {
        Some(info) => info,
        None => return (-EINVAL) as usize,
    };
    let phys_off = VirtAddr::new(boot.physical_memory_offset);

    let mut cap = crate::cap::Capability::empty();
    let cap_bytes = unsafe {
        core::slice::from_raw_parts_mut(
            &mut cap as *mut crate::cap::Capability as *mut u8,
            core::mem::size_of::<crate::cap::Capability>(),
        )
    };
    if copy_bytes_from_user(phys_off, cap_ptr, 0, cap_bytes).is_err() {
        return (-EINVAL) as usize;
    }

    if !crate::cap::verify(&cap) {
        return (-EPERM) as usize;
    }
    let rights = crate::cap::Rights::from_bits_truncate(cap.rights);
    if !rights.contains(crate::cap::Rights::W) {
        return (-EPERM) as usize;
    }

    let res = crate::cap::resid::ResId::new(cap.res_id);
    if res.ty() != crate::event::tx::EVENT_TX_RESOURCE_TYPE {
        return (-EINVAL) as usize;
    }

    let Some(pid) = crate::proc::current_pid() else {
        return (-EPERM) as usize;
    };
    if !crate::cap::table::contains(pid, res) {
        return (-EPERM) as usize;
    }

    match crate::event::tx::signal_event(res.payload()) {
        Ok(_) => 0,
        Err(crate::event::tx::EventTxError::NotFound) => (-ENOENT) as usize,
        Err(crate::event::tx::EventTxError::Invalid) => (-EINVAL) as usize,
        Err(crate::event::tx::EventTxError::Perm) => (-EPERM) as usize,
        Err(crate::event::tx::EventTxError::Busy) => (-EPERM) as usize,
    }
}

pub(super) fn sys_exo_eventtx_observe_v1(
    input: usize,
    output: usize,
    reserved: usize,
    _: usize,
    _: usize,
    _: usize,
) -> usize {
    use abi::errno::{EINVAL, EPERM};
    use abi::eventtx::{EventTxObserveReplyV1, EventTxObserveRequestV1};
    if input == 0 || output == 0 || reserved != 0 {
        return (-EINVAL) as usize;
    }
    let Some(pid) = crate::proc::current_pid() else {
        return (-EPERM) as usize;
    };
    let Some(boot) = crate::BOOT_INFO.get() else {
        return (-EINVAL) as usize;
    };
    let phys_off = x86_64::VirtAddr::new(boot.physical_memory_offset);
    let mut raw = [0u8; core::mem::size_of::<EventTxObserveRequestV1>()];
    if copy_bytes_from_user(phys_off, input, 0, &mut raw).is_err() {
        return (-EINVAL) as usize;
    }
    let request =
        unsafe { core::ptr::read_unaligned(raw.as_ptr().cast::<EventTxObserveRequestV1>()) };
    if !request.canonical() {
        return (-EINVAL) as usize;
    }
    let (root, _) = x86_64::registers::control::Cr3::read();
    let prepared = match crate::arch::x86_64::paging::prepare_user_write_at_checked(
        root.start_address(),
        phys_off,
        output,
        core::mem::size_of::<EventTxObserveReplyV1>(),
    ) {
        Ok(prepared) => prepared,
        Err(()) => return (-EINVAL) as usize,
    };
    let namespace = crate::namespace::binding_or_unbound(pid).pid;
    let operand = crate::cap::table::ExactCapabilityMutationRequestV1::scoped(
        pid,
        request.capability,
        crate::cap::Rights::R.bits(),
        namespace,
        abi::capability::CapabilityDomain::PID,
    );
    let Some(captured) = crate::cap::table::ExactCapabilityMutationAuthorityV1::capture(&[operand])
    else {
        return (-EPERM) as usize;
    };
    if crate::namespace::binding_or_unbound(pid).pid != namespace {
        return (-EPERM) as usize;
    }
    let Some(reply) = captured.observe_eventtx(pid, namespace, request) else {
        return (-EPERM) as usize;
    };
    if prepared.copy_exact(&reply.encode()).is_err() {
        return (-EINVAL) as usize;
    }
    0
}

pub(super) fn sys_exo_event_query(
    out_ptr: usize,
    len: usize,
    event_id: usize,
    flags: usize,
    _: usize,
    _: usize,
) -> usize {
    use abi::errno::{EINVAL, ENOENT, EPERM};
    use x86_64::VirtAddr;

    if out_ptr == 0 || flags != 0 {
        return (-EINVAL) as usize;
    }

    let required = core::mem::size_of::<abi::eventtx::EventTxStatsV1>();
    if len < required {
        return (-EINVAL) as usize;
    }

    let Ok(event_id) = u32::try_from(event_id) else {
        return (-EINVAL) as usize;
    };
    let event_id = event_id & 0x0FFF_FFFF;

    if event_id != 0 {
        let Some(pid) = crate::proc::current_pid() else {
            return (-EPERM) as usize;
        };
        let res =
            crate::cap::resid::ResId::make(crate::event::tx::EVENT_TX_RESOURCE_TYPE, event_id);
        if !crate::cap::table::contains(pid, res) {
            return (-EPERM) as usize;
        }
    }

    let stats = crate::event::tx::query_stats(event_id);
    if event_id != 0 && stats.active_events == 0 {
        return (-ENOENT) as usize;
    }

    let boot = match crate::BOOT_INFO.get() {
        Some(info) => info,
        None => return (-EINVAL) as usize,
    };
    let phys_off = VirtAddr::new(boot.physical_memory_offset);
    let bytes = unsafe {
        core::slice::from_raw_parts(
            &stats as *const abi::eventtx::EventTxStatsV1 as *const u8,
            required,
        )
    };
    if copy_bytes_to_user(phys_off, out_ptr, 0, bytes).is_err() {
        return (-EINVAL) as usize;
    }
    0
}

pub(super) fn sys_exo_lease_poll(
    out_ptr: usize,
    len: usize,
    _: usize,
    _: usize,
    _: usize,
    _: usize,
) -> usize {
    use abi::errno::{EAGAIN, EINVAL, EPERM};
    use x86_64::VirtAddr;

    if out_ptr == 0 {
        return (-EINVAL) as usize;
    }

    let required = core::mem::size_of::<abi::lease::LeaseNoticeV1>();
    if len < required {
        return (-EINVAL) as usize;
    }

    let Some(pid) = crate::proc::current_pid() else {
        return (-EPERM) as usize;
    };
    let now_tick = crate::cap::lease::now_tick();
    let notice = match crate::cap::lease::poll_notice(pid, now_tick) {
        Ok(n) => n,
        Err(crate::cap::lease::LeaseError::NoNotice) => return (-EAGAIN) as usize,
        Err(crate::cap::lease::LeaseError::Invalid) => return (-EINVAL) as usize,
        Err(_) => return (-EPERM) as usize,
    };

    let boot = match crate::BOOT_INFO.get() {
        Some(info) => info,
        None => return (-EINVAL) as usize,
    };
    let phys_off = VirtAddr::new(boot.physical_memory_offset);
    let bytes = unsafe {
        core::slice::from_raw_parts(
            &notice as *const abi::lease::LeaseNoticeV1 as *const u8,
            required,
        )
    };
    if copy_bytes_to_user(phys_off, out_ptr, 0, bytes).is_err() {
        return (-EINVAL) as usize;
    }
    0
}

pub(super) fn sys_exo_lease_ack(
    lease_id: usize,
    _: usize,
    _: usize,
    _: usize,
    _: usize,
    _: usize,
) -> usize {
    use abi::errno::{EBUSY, EINVAL, ENOENT, EPERM};

    let Ok(lease_id) = u32::try_from(lease_id) else {
        return (-EINVAL) as usize;
    };

    let Some(pid) = crate::proc::current_pid() else {
        return (-EPERM) as usize;
    };
    let now_tick = crate::cap::lease::now_tick();
    match crate::cap::lease::ack(pid, lease_id, now_tick) {
        Ok(()) => 0,
        Err(crate::cap::lease::LeaseError::NotFound) => (-ENOENT) as usize,
        Err(crate::cap::lease::LeaseError::Perm) => (-EPERM) as usize,
        Err(crate::cap::lease::LeaseError::Busy) => (-EBUSY) as usize,
        Err(crate::cap::lease::LeaseError::Invalid) => (-EINVAL) as usize,
        Err(crate::cap::lease::LeaseError::NoNotice) => (-EINVAL) as usize,
    }
}

pub(super) fn sys_exo_lease_query(
    lease_id: usize,
    out_ptr: usize,
    len: usize,
    _: usize,
    _: usize,
    _: usize,
) -> usize {
    use abi::errno::{EINVAL, ENOENT, EPERM};
    use x86_64::VirtAddr;

    let Ok(lease_id) = u32::try_from(lease_id) else {
        return (-EINVAL) as usize;
    };
    if out_ptr == 0 {
        return (-EINVAL) as usize;
    }

    let required = core::mem::size_of::<abi::lease::LeaseInfoV1>();
    if len < required {
        return (-EINVAL) as usize;
    }

    let info = match crate::cap::lease::query(lease_id) {
        Ok(v) => v,
        Err(crate::cap::lease::LeaseError::NotFound) => return (-ENOENT) as usize,
        Err(crate::cap::lease::LeaseError::Invalid) => return (-EINVAL) as usize,
        Err(_) => return (-EPERM) as usize,
    };

    let Some(pid) = crate::proc::current_pid() else {
        return (-EPERM) as usize;
    };
    if pid != info.provider_pid && pid != info.consumer_pid {
        return (-EPERM) as usize;
    }

    let boot = match crate::BOOT_INFO.get() {
        Some(info) => info,
        None => return (-EINVAL) as usize,
    };
    let phys_off = VirtAddr::new(boot.physical_memory_offset);
    let bytes = unsafe {
        core::slice::from_raw_parts(
            &info as *const abi::lease::LeaseInfoV1 as *const u8,
            required,
        )
    };
    if copy_bytes_to_user(phys_off, out_ptr, 0, bytes).is_err() {
        return (-EINVAL) as usize;
    }
    0
}

pub(super) fn sys_exo_lease_stats(
    out_ptr: usize,
    len: usize,
    _: usize,
    _: usize,
    _: usize,
    _: usize,
) -> usize {
    use abi::errno::EINVAL;
    use x86_64::VirtAddr;

    if out_ptr == 0 {
        return (-EINVAL) as usize;
    }
    let required = core::mem::size_of::<abi::lease::LeaseStatsV1>();
    if len < required {
        return (-EINVAL) as usize;
    }

    let stats = crate::cap::lease::stats_snapshot();
    let boot = match crate::BOOT_INFO.get() {
        Some(info) => info,
        None => return (-EINVAL) as usize,
    };
    let phys_off = VirtAddr::new(boot.physical_memory_offset);
    let bytes = unsafe {
        core::slice::from_raw_parts(
            &stats as *const abi::lease::LeaseStatsV1 as *const u8,
            required,
        )
    };
    if copy_bytes_to_user(phys_off, out_ptr, 0, bytes).is_err() {
        return (-EINVAL) as usize;
    }
    0
}

pub(super) fn sys_exo_commit(
    tx_ptr: usize,
    tx_len: usize,
    cert_ptr: usize,
    cert_len: usize,
    out_ptr: usize,
    out_len: usize,
) -> usize {
    use abi::commit::{
        COMMIT_CERT_VERSION_V1, COMMIT_CERT_VERSION_V2, COMMIT_RESULT_VERSION_V1,
        COMMIT_TX_FAILED_INDEX_NONE, COMMIT_WITNESS_LEN_MAX_V1, COMMIT_WITNESS_VERSION_V1,
        CommitCertV1, CommitCertV2, CommitKindV1, CommitRejectReasonV1, CommitResultV1,
        CommitWitnessHeaderV1, CommitWitnessKindV1, commit_tx_hash_v2, commit_witness_hash_v2,
        expected_witness_kind_for_tx,
    };
    use abi::errno::{EACCES, EBUSY, EINVAL, ENOSYS, EPERM};
    use abi::maptx::{
        MAPTX_OP_MAP, MAPTX_VERSION_V1, MapTxHeaderV1, MapTxOpV1, MapTxRejectReasonV1,
    };
    use sha2::{Digest, Sha256};
    use x86_64::VirtAddr;

    #[inline(always)]
    fn errno_for_maptx_reason(reason: MapTxRejectReasonV1) -> isize {
        match reason {
            MapTxRejectReasonV1::Ok => 0,
            MapTxRejectReasonV1::Invalid
            | MapTxRejectReasonV1::Misaligned
            | MapTxRejectReasonV1::OutOfRange
            | MapTxRejectReasonV1::NotSorted
            | MapTxRejectReasonV1::Overlap
            | MapTxRejectReasonV1::HugePage
            | MapTxRejectReasonV1::Unsupported => EINVAL,
            MapTxRejectReasonV1::Sealed
            | MapTxRejectReasonV1::InvalidCap
            | MapTxRejectReasonV1::FrameNotOwned
            | MapTxRejectReasonV1::PermEscalation => EPERM,
            MapTxRejectReasonV1::Busy => EBUSY,
        }
    }

    fn write_out(phys_off: VirtAddr, out_ptr: usize, out_len: usize, out: &CommitResultV1) {
        if out_ptr == 0 {
            return;
        }
        let need = core::mem::size_of::<CommitResultV1>();
        if out_len < need {
            return;
        }
        let bytes = unsafe {
            core::slice::from_raw_parts((out as *const CommitResultV1).cast::<u8>(), need)
        };
        let _ = copy_bytes_to_user(phys_off, out_ptr, 0, bytes);
    }

    fn hex_lower_32<'a>(bytes: &[u8; 32], out: &'a mut [u8; 64]) -> &'a str {
        const LUT: &[u8; 16] = b"0123456789abcdef";
        for (i, &b) in bytes.iter().enumerate() {
            out[i * 2] = LUT[(b >> 4) as usize];
            out[i * 2 + 1] = LUT[(b & 0x0f) as usize];
        }
        // SAFETY: LUT is ASCII, and we only write ASCII bytes into `out`.
        unsafe { core::str::from_utf8_unchecked(out) }
    }

    fn sha256_bytes(bytes: &[u8]) -> [u8; 32] {
        let mut hasher = Sha256::new();
        hasher.update(bytes);
        let digest = hasher.finalize();
        let mut out = [0u8; 32];
        out.copy_from_slice(&digest);
        out
    }

    let out_size = core::mem::size_of::<CommitResultV1>();
    if out_ptr != 0 && out_len < out_size {
        return (-EINVAL) as usize;
    }
    if tx_ptr == 0 || tx_len == 0 || cert_ptr == 0 {
        return (-EINVAL) as usize;
    }
    if cert_len < 8 {
        return (-EINVAL) as usize;
    }

    let boot = match crate::BOOT_INFO.get() {
        Some(info) => info,
        None => return (-EINVAL) as usize,
    };
    let phys_off = VirtAddr::new(boot.physical_memory_offset);

    let mut cert_leading = [0u8; 8];
    if copy_bytes_from_user(phys_off, cert_ptr, 0, &mut cert_leading).is_err() {
        return (-EINVAL) as usize;
    }
    let cert_version = u32::from_le_bytes([
        cert_leading[0],
        cert_leading[1],
        cert_leading[2],
        cert_leading[3],
    ]);
    let cert_kind_raw = u32::from_le_bytes([
        cert_leading[4],
        cert_leading[5],
        cert_leading[6],
        cert_leading[7],
    ]);

    let mut out = CommitResultV1 {
        version: COMMIT_RESULT_VERSION_V1,
        flags: 0,
        reason: CommitRejectReasonV1::Ok as u32,
        kind: cert_kind_raw,
        tx_failed_index: COMMIT_TX_FAILED_INDEX_NONE,
        tx_reason: 0,
    };

    let cert_prefix_len = match cert_version {
        COMMIT_CERT_VERSION_V1 => core::mem::size_of::<CommitCertV1>(),
        COMMIT_CERT_VERSION_V2 => core::mem::size_of::<CommitCertV2>(),
        _ => {
            out.reason = CommitRejectReasonV1::WrongVersion as u32;
            write_out(phys_off, out_ptr, out_len, &out);
            return (-EINVAL) as usize;
        }
    };
    if cert_len < cert_prefix_len {
        out.reason = CommitRejectReasonV1::Invalid as u32;
        write_out(phys_off, out_ptr, out_len, &out);
        return (-EINVAL) as usize;
    }

    let mut cert_prefix = alloc::vec![0u8; cert_prefix_len];
    if copy_bytes_from_user(phys_off, cert_ptr, 0, &mut cert_prefix).is_err() {
        out.reason = CommitRejectReasonV1::Invalid as u32;
        write_out(phys_off, out_ptr, out_len, &out);
        return (-EINVAL) as usize;
    }

    let (
        kind_raw,
        witness_kind_raw,
        witness_len_raw,
        constitution_hash,
        cert_tx_hash,
        cert_witness_hash,
    ) = if cert_version == COMMIT_CERT_VERSION_V1 {
        let cert: CommitCertV1 =
            unsafe { core::ptr::read_unaligned(cert_prefix.as_ptr() as *const CommitCertV1) };
        (
            cert.header.kind,
            cert.witness_kind_raw(),
            cert.witness_len,
            cert.header.constitution_hash,
            cert.header.tx_hash,
            None,
        )
    } else if cert_version == COMMIT_CERT_VERSION_V2 {
        let cert: CommitCertV2 =
            unsafe { core::ptr::read_unaligned(cert_prefix.as_ptr() as *const CommitCertV2) };
        if cert.header.flags != 0 {
            out.reason = CommitRejectReasonV1::Invalid as u32;
            write_out(phys_off, out_ptr, out_len, &out);
            return (-EINVAL) as usize;
        }
        (
            cert.header.kind,
            cert.witness_kind_raw(),
            cert.witness_len,
            cert.header.constitution_hash,
            cert.header.tx_hash,
            Some(cert.header.witness_hash),
        )
    } else {
        out.reason = CommitRejectReasonV1::WrongVersion as u32;
        write_out(phys_off, out_ptr, out_len, &out);
        return (-EINVAL) as usize;
    };
    out.kind = kind_raw;

    let Some(kind) = CommitKindV1::from_raw(kind_raw) else {
        out.reason = CommitRejectReasonV1::UnsupportedKind as u32;
        write_out(phys_off, out_ptr, out_len, &out);
        return (-EINVAL) as usize;
    };
    let Some(witness_kind) = CommitWitnessKindV1::from_raw(witness_kind_raw) else {
        out.reason = CommitRejectReasonV1::WitnessUnsupported as u32;
        write_out(phys_off, out_ptr, out_len, &out);
        return (-EINVAL) as usize;
    };

    if !crate::spec::generated::HAS_GENERATED {
        out.reason = CommitRejectReasonV1::SpecMismatch as u32;
        write_out(phys_off, out_ptr, out_len, &out);
        serial_println!("[COMMIT][ERROR] gen/* missing -> fail-closed");
        return (-EACCES) as usize;
    }
    if constitution_hash != crate::spec::generated::SPEC_HASH {
        out.reason = CommitRejectReasonV1::SpecMismatch as u32;
        write_out(phys_off, out_ptr, out_len, &out);
        let mut got = [0u8; 64];
        serial_println!(
            "[COMMIT] reject kind={:?} reason=spec_mismatch want={} got={}",
            kind,
            crate::spec::generated::SPEC_HASH_HEX,
            hex_lower_32(&constitution_hash, &mut got)
        );
        return (-EPERM) as usize;
    }

    if witness_len_raw > COMMIT_WITNESS_LEN_MAX_V1 {
        out.reason = CommitRejectReasonV1::WitnessTooLarge as u32;
        write_out(phys_off, out_ptr, out_len, &out);
        return (-EINVAL) as usize;
    }
    let witness_len = witness_len_raw as usize;
    let cert_need = cert_prefix_len + witness_len;
    if cert_len != cert_need {
        out.reason = CommitRejectReasonV1::Invalid as u32;
        write_out(phys_off, out_ptr, out_len, &out);
        return (-EINVAL) as usize;
    }
    let mut witness_bytes = alloc::vec![0u8; witness_len];
    if witness_len != 0
        && copy_bytes_from_user(phys_off, cert_ptr, cert_prefix_len, &mut witness_bytes).is_err()
    {
        out.reason = CommitRejectReasonV1::WitnessMalformed as u32;
        write_out(phys_off, out_ptr, out_len, &out);
        return (-EINVAL) as usize;
    }
    if let Some(expected_witness_hash) = cert_witness_hash {
        let witness_hash = commit_witness_hash_v2(&witness_bytes);
        if witness_hash != expected_witness_hash {
            out.reason = CommitRejectReasonV1::WitnessHashMismatch as u32;
            write_out(phys_off, out_ptr, out_len, &out);
            let mut want = [0u8; 64];
            let mut got = [0u8; 64];
            serial_println!(
                "[COMMIT] reject kind={:?} reason=witness_hash_mismatch want={} got={}",
                kind,
                hex_lower_32(&expected_witness_hash, &mut want),
                hex_lower_32(&witness_hash, &mut got)
            );
            return (-EPERM) as usize;
        }
    }
    if witness_kind == CommitWitnessKindV1::None {
        if witness_len != 0 || kind != CommitKindV1::MapTx {
            out.reason = CommitRejectReasonV1::WitnessKindMismatch as u32;
            write_out(phys_off, out_ptr, out_len, &out);
            return (-EINVAL) as usize;
        }
    } else {
        let expected_witness = expected_witness_kind_for_tx(kind);
        if witness_kind != expected_witness
            || witness_len < core::mem::size_of::<CommitWitnessHeaderV1>()
        {
            out.reason = CommitRejectReasonV1::WitnessKindMismatch as u32;
            write_out(phys_off, out_ptr, out_len, &out);
            return (-EINVAL) as usize;
        }
        let witness_header: CommitWitnessHeaderV1 = unsafe {
            core::ptr::read_unaligned(witness_bytes.as_ptr() as *const CommitWitnessHeaderV1)
        };
        if witness_header.version != COMMIT_WITNESS_VERSION_V1
            || witness_header.tx_kind != kind as u32
            || witness_header.witness_kind != witness_kind as u32
        {
            out.reason = CommitRejectReasonV1::WitnessMalformed as u32;
            write_out(phys_off, out_ptr, out_len, &out);
            return (-EINVAL) as usize;
        }
    }

    // cert hash (v0: header only)
    let cert_hash = sha256_bytes(&cert_prefix);

    match kind {
        CommitKindV1::MapTx => {
            let header_size = core::mem::size_of::<MapTxHeaderV1>();
            let op_size = core::mem::size_of::<MapTxOpV1>();

            if tx_len < header_size {
                out.reason = CommitRejectReasonV1::Invalid as u32;
                write_out(phys_off, out_ptr, out_len, &out);
                return (-EINVAL) as usize;
            }

            let mut header_bytes = [0u8; core::mem::size_of::<MapTxHeaderV1>()];
            if copy_bytes_from_user(phys_off, tx_ptr, 0, &mut header_bytes).is_err() {
                out.reason = CommitRejectReasonV1::Invalid as u32;
                write_out(phys_off, out_ptr, out_len, &out);
                return (-EINVAL) as usize;
            }
            let header: MapTxHeaderV1 =
                unsafe { core::ptr::read_unaligned(header_bytes.as_ptr() as *const MapTxHeaderV1) };
            if header.version != MAPTX_VERSION_V1 {
                out.reason = CommitRejectReasonV1::Invalid as u32;
                write_out(phys_off, out_ptr, out_len, &out);
                return (-EINVAL) as usize;
            }

            let op_count = header.op_count as usize;
            if op_count > crate::memory::maptx::MAX_OPS_V1 {
                out.reason = CommitRejectReasonV1::Invalid as u32;
                write_out(phys_off, out_ptr, out_len, &out);
                return (-EINVAL) as usize;
            }
            let Some(expected_len) = header_size
                .checked_add(op_count.checked_mul(op_size).unwrap_or(usize::MAX))
                .filter(|v| *v == tx_len)
            else {
                out.reason = CommitRejectReasonV1::Invalid as u32;
                write_out(phys_off, out_ptr, out_len, &out);
                return (-EINVAL) as usize;
            };

            let mut raw = alloc::vec![0u8; expected_len];
            if copy_bytes_from_user(phys_off, tx_ptr, 0, &mut raw).is_err() {
                out.reason = CommitRejectReasonV1::Invalid as u32;
                write_out(phys_off, out_ptr, out_len, &out);
                return (-EINVAL) as usize;
            }

            let tx_hash = if cert_version == COMMIT_CERT_VERSION_V2 {
                commit_tx_hash_v2(&raw)
            } else {
                sha256_bytes(&raw)
            };
            if tx_hash != cert_tx_hash {
                out.reason = CommitRejectReasonV1::TxHashMismatch as u32;
                write_out(phys_off, out_ptr, out_len, &out);
                let mut want = [0u8; 64];
                let mut got = [0u8; 64];
                let mut c1 = [0u8; 64];
                serial_println!(
                    "[COMMIT] reject kind=MapTx reason=tx_hash_mismatch want={} got={} constitution={} cert={}",
                    hex_lower_32(&cert_tx_hash, &mut want),
                    hex_lower_32(&tx_hash, &mut got),
                    crate::spec::generated::SPEC_HASH_HEX,
                    hex_lower_32(&cert_hash, &mut c1)
                );
                return (-EPERM) as usize;
            }

            let mut ops: alloc::vec::Vec<MapTxOpV1> = alloc::vec::Vec::with_capacity(op_count);
            for i in 0..op_count {
                let off = header_size + i * op_size;
                let op: MapTxOpV1 =
                    unsafe { core::ptr::read_unaligned(raw.as_ptr().add(off) as *const MapTxOpV1) };
                ops.push(op);
            }

            let Some(pid) = crate::proc::current_pid() else {
                out.reason = CommitRejectReasonV1::Invalid as u32;
                write_out(phys_off, out_ptr, out_len, &out);
                return (-EPERM) as usize;
            };
            let mut capability_requests = alloc::vec::Vec::new();
            if capability_requests.try_reserve_exact(op_count).is_err() {
                return (-EBUSY) as usize;
            }
            for op in &ops {
                if op.kind != MAPTX_OP_MAP {
                    continue;
                }
                capability_requests.push(
                    crate::cap::table::ExactCapabilityMutationRequestV1::resident(
                        pid,
                        crate::cap::Capability {
                            res_id: op.cap_res_id,
                            rights: op.cap_rights,
                            mac: op.cap_mac,
                        },
                        0,
                    ),
                );
            }
            let capability_authority = if capability_requests.is_empty() {
                None
            } else {
                match crate::cap::table::ExactCapabilityMutationAuthorityV1::capture(
                    &capability_requests,
                ) {
                    Some(authority) => Some(authority),
                    None => return (-EPERM) as usize,
                }
            };
            if let Err(rej) =
                crate::memory::maptx::verify_ops_exact(pid, &ops, capability_authority.as_ref())
            {
                out.reason = CommitRejectReasonV1::TxRejected as u32;
                out.tx_failed_index = rej.index;
                out.tx_reason = rej.reason as u32;
                write_out(phys_off, out_ptr, out_len, &out);
                let mut tx_hex = [0u8; 64];
                let mut cert_hex = [0u8; 64];
                serial_println!(
                    "[COMMIT] reject kind=MapTx reason=verify idx=0x{:x} tx_reason=0x{:x} tx={} cert={}",
                    rej.index,
                    rej.reason as u32,
                    hex_lower_32(&tx_hash, &mut tx_hex),
                    hex_lower_32(&cert_hash, &mut cert_hex)
                );
                let errno = errno_for_maptx_reason(rej.reason);
                return (-(errno)) as usize;
            }

            let target_pml4_phys = {
                use x86_64::registers::control::Cr3;
                Cr3::read().0.start_address().as_u64()
            };

            let apply_res = {
                let Ok(_kernel_cr3) =
                    crate::arch::x86_64::execution::borrow_kernel_cr3_temporarily_v1()
                else {
                    out.reason = CommitRejectReasonV1::Invalid as u32;
                    write_out(phys_off, out_ptr, out_len, &out);
                    return (-EACCES) as usize;
                };
                crate::memory::maptx::apply_ops_exact(
                    pid,
                    target_pml4_phys,
                    &ops,
                    phys_off,
                    capability_authority.as_ref(),
                )
            };
            if let Err(rej) = apply_res {
                out.reason = CommitRejectReasonV1::TxRejected as u32;
                out.tx_failed_index = rej.index;
                out.tx_reason = rej.reason as u32;
                write_out(phys_off, out_ptr, out_len, &out);
                let mut tx_hex = [0u8; 64];
                let mut cert_hex = [0u8; 64];
                serial_println!(
                    "[COMMIT] reject kind=MapTx reason=apply idx=0x{:x} tx_reason=0x{:x} tx={} cert={}",
                    rej.index,
                    rej.reason as u32,
                    hex_lower_32(&tx_hash, &mut tx_hex),
                    hex_lower_32(&cert_hash, &mut cert_hex)
                );
                let errno = errno_for_maptx_reason(rej.reason);
                return (-(errno)) as usize;
            }
            drop(capability_authority);

            write_out(phys_off, out_ptr, out_len, &out);
            let mut tx_hex = [0u8; 64];
            let mut cert_hex = [0u8; 64];
            serial_println!(
                "[COMMIT] ok kind=MapTx constitution={} tx={} cert={}",
                crate::spec::generated::SPEC_HASH_HEX,
                hex_lower_32(&tx_hash, &mut tx_hex),
                hex_lower_32(&cert_hash, &mut cert_hex)
            );
            0
        }
        _ => {
            out.reason = CommitRejectReasonV1::UnsupportedKind as u32;
            write_out(phys_off, out_ptr, out_len, &out);
            (-ENOSYS) as usize
        }
    }
}
