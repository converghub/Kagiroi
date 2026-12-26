use abi::linux_initial_stack::{
    AT_EGID as LINUX_AT_EGID, AT_EUID as LINUX_AT_EUID, AT_EXECFN as LINUX_AT_EXECFN,
    AT_GID as LINUX_AT_GID, AT_SECURE as LINUX_AT_SECURE, AT_UID as LINUX_AT_UID,
};
use alloc::vec;
use kagiroi_compat_rt as lc_linux_loader;

/// Values retained from completed image preparation. These values do not prove
/// set-entry, enrollment, execution, or process/current-liveness authority.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LinuxElfLoadReceiptV1 {
    pub main_load_bias: u64,
    pub main_entry: u64,
    pub interpreter_load_bias: u64,
    pub dispatch_entry: u64,
    pub entry_stack: u64,
}

/// Linux ELF(ELF64 SysV) 互換の最小ローダ:
/// - PT_LOAD と明示された stack layout をマップ
/// - argc/argv/envp/auxv を Linux 互換レイアウトでスタックへ構築
/// - entry と RSP を上書きする（カーネル側の -8 調整を見越し、`sp + 8` を渡す）
pub fn load_linux_elf(
    proc: &ProcCap,
    elf_bytes: &[u8],
    stack: LinuxStackLayout,
    argv: &[&str],
    env: &[&str],
) -> Result<()> {
    load_linux_elf_with_interp_view(proc, elf_bytes, stack, argv, env, None)
}

pub fn load_linux_elf_with_interp_view(
    proc: &ProcCap,
    elf_bytes: &[u8],
    stack: LinuxStackLayout,
    argv: &[&str],
    env: &[&str],
    interp_view: Option<&LinuxInterpLoadView<'_>>,
) -> Result<()> {
    load_linux_elf_with_interp_view_and_cwd(proc, elf_bytes, stack, argv, env, interp_view, None)
}

pub fn load_linux_elf_with_interp_view_and_cwd(
    proc: &ProcCap,
    elf_bytes: &[u8],
    stack: LinuxStackLayout,
    argv: &[&str],
    env: &[&str],
    interp_view: Option<&LinuxInterpLoadView<'_>>,
    initial_cwd: Option<&str>,
) -> Result<()> {
    let snapshot = resolve_linux_elf_snapshot(elf_bytes, interp_view)?;
    load_linux_elf_snapshot_receipt_with_cwd(proc, &snapshot, stack, argv, env, initial_cwd)
        .map(|_| ())
}

/// Load only from a pre-create, consumer-owned snapshot. This path never
/// consults rootfs/VFS after creation and rejects any main/interpreter shape
/// mismatch before mapping the target.
pub fn load_linux_elf_snapshot_with_cwd(
    proc: &ProcCap,
    snapshot: &ResolvedLinuxElfSnapshot,
    stack: LinuxStackLayout,
    argv: &[&str],
    env: &[&str],
    initial_cwd: Option<&str>,
) -> Result<()> {
    load_linux_elf_snapshot_receipt_with_cwd(proc, snapshot, stack, argv, env, initial_cwd)
        .map(|_| ())
}

/// The immutable snapshot's actual successful load, including its main bias.
pub fn load_linux_elf_snapshot_receipt_with_cwd(
    proc: &ProcCap,
    snapshot: &ResolvedLinuxElfSnapshot,
    stack: LinuxStackLayout,
    argv: &[&str],
    env: &[&str],
    initial_cwd: Option<&str>,
) -> Result<LinuxElfLoadReceiptV1> {
    load_linux_elf_snapshot_receipt_with_path(proc, snapshot, stack, argv, env, initial_cwd, None)
}

pub fn load_linux_elf_snapshot_receipt_with_path(
    proc: &ProcCap,
    snapshot: &ResolvedLinuxElfSnapshot,
    stack: LinuxStackLayout,
    argv: &[&str],
    env: &[&str],
    initial_cwd: Option<&str>,
    executable_path: Option<&str>,
) -> Result<LinuxElfLoadReceiptV1> {
    load_linux_elf_snapshot_as(
        proc,
        snapshot,
        stack,
        argv,
        env,
        initial_cwd,
        executable_path,
        None,
    )
}

pub fn load_linux_elf_snapshot_as(
    proc: &ProcCap,
    snapshot: &ResolvedLinuxElfSnapshot,
    stack: LinuxStackLayout,
    argv: &[&str],
    env: &[&str],
    initial_cwd: Option<&str>,
    executable_path: Option<&str>,
    user: Option<abi::linux_forward::InitialUserV1>,
) -> Result<LinuxElfLoadReceiptV1> {
    load_linux_elf_snapshot_file_as(
        proc,
        snapshot,
        stack,
        argv,
        env,
        initial_cwd,
        executable_path,
        user,
        None,
    )
}

/// Resolve the requested boot source and bind it to the retained main.

pub fn load_linux_elf_snapshot_file_as(
    proc: &ProcCap,
    snapshot: &ResolvedLinuxElfSnapshot,
    stack: LinuxStackLayout,
    argv: &[&str],
    env: &[&str],
    initial_cwd: Option<&str>,
    executable_path: Option<&str>,
    user: Option<abi::linux_forward::InitialUserV1>,
    public_main_digest: Option<[u8; 32]>,
) -> Result<LinuxElfLoadReceiptV1> {
    let file = match (public_main_digest, executable_path) {
        (Some(digest), Some(path))
            if image_sha256::digest_parts(&[snapshot.main_bytes()]) == digest =>
        {
            let facts = crate::process_image_replacement::public_boot_facts(path)
                .or_else(|_| crate::process_image_replacement::kernel_view_file_facts(path))
                .map_err(|_| Error::PermissionDenied)?;
            if facts.byte_len != snapshot.main_bytes().len() as u64
                || facts.content_digest != digest
            {
                return Err(Error::PermissionDenied);
            }
            (facts.archive_member != 0).then_some((
                snapshot.main_bytes(),
                PublicFileSourceV1 {
                    archive_member: facts.archive_member,
                    len: facts.byte_len,
                    digest,
                },
            ))
        }
        (Some(_), _) => return Err(Error::InvalidArgument),
        (None, _) => None,
    };
    validate_linux_elf_snapshot(snapshot)?;
    load_validated_linux_elf(
        proc,
        snapshot,
        stack,
        argv,
        env,
        initial_cwd,
        executable_path,
        user,
        file,
    )
}

fn load_validated_linux_elf(
    proc: &ProcCap,
    snapshot: &ResolvedLinuxElfSnapshot,
    stack: LinuxStackLayout,
    argv: &[&str],
    env: &[&str],
    initial_cwd: Option<&str>,
    executable_path: Option<&str>,
    user: Option<abi::linux_forward::InitialUserV1>,
    file: Option<(&[u8], PublicFileSourceV1)>,
) -> Result<LinuxElfLoadReceiptV1> {
    // Preserve the established ProcCap API's empty-argv compatibility. The
    // prepare-only API requires the caller's actual argv and never invents it.
    let fallback_argv = ["posix"];
    let argv = if argv.is_empty() {
        &fallback_argv
    } else {
        argv
    };
    let mut target = ProcLinuxElfImageTargetV1 { proc, file };
    let receipt = prepare_validated_linux_elf_image(
        &mut target,
        snapshot,
        stack,
        argv,
        env,
        executable_path.map_or(LinuxExecfnInputV1::Argv0, LinuxExecfnInputV1::Exact),
        LinuxElfLoadContextV1::ProcInitialImage {
            pid: proc.pid(),
            user,
        },
    )?;
    finalize_linux_elf_image(proc, &receipt, initial_cwd, user)?;
    Ok(receipt)
}

/// Load the first image of `proc` from verified windows of its boot file:
/// the same preparation and enrollment as a retained snapshot, without the
/// whole file in this loader's memory.
pub(crate) fn load_windowed_linux_elf(
    proc: &ProcCap,
    plan: &windowed::Plan,
    file: &mut impl windowed::VerifiedFile,
    interp: Option<&[u8]>,
    stack: LinuxStackLayout,
    argv: &[&str],
    env: &[&str],
    initial_cwd: Option<&str>,
    executable_path: Option<&str>,
    user: Option<abi::linux_forward::InitialUserV1>,
) -> Result<LinuxElfLoadReceiptV1> {
    prepare_windowed_initial_image(
        &mut ProcLinuxElfImageTargetV1 { proc, file: None },
        proc.pid(),
        plan,
        file,
        interp,
        stack,
        argv,
        env,
        executable_path,
        user,
        |receipt| finalize_linux_elf_image(proc, receipt, initial_cwd, user),
    )
}

fn prepare_windowed_initial_image(
    target: &mut impl LinuxElfImageTargetV1,
    pid: u32,
    plan: &windowed::Plan,
    file: &mut impl windowed::VerifiedFile,
    interp: Option<&[u8]>,
    stack: LinuxStackLayout,
    argv: &[&str],
    env: &[&str],
    executable_path: Option<&str>,
    user: Option<abi::linux_forward::InitialUserV1>,
    finalize: impl FnOnce(&LinuxElfLoadReceiptV1) -> Result<()>,
) -> Result<LinuxElfLoadReceiptV1> {
    let fallback_argv = ["posix"];
    let argv = if argv.is_empty() {
        &fallback_argv
    } else {
        argv
    };
    let receipt = plan.prepare_in(
        file,
        interp,
        target,
        stack,
        argv,
        env,
        executable_path.map_or(LinuxExecfnInputV1::Argv0, LinuxExecfnInputV1::Exact),
        LinuxElfLoadContextV1::ProcInitialImage { pid, user },
    )?;
    finalize(&receipt)?;
    Ok(receipt)
}

fn finalize_linux_elf_image(
    proc: &ProcCap,
    receipt: &LinuxElfLoadReceiptV1,
    initial_cwd: Option<&str>,
    user: Option<abi::linux_forward::InitialUserV1>,
) -> Result<()> {
    if let Err(error) = crate::proc::set_entry(
        proc,
        receipt.dispatch_entry as usize,
        receipt.entry_stack as usize,
    ) {
        diag_err("[ELFLOAD] set_entry err=", error);
        return Err(error);
    }
    if let Err(error) = lc_linux_loader::linux_forward::enroll_linux_image(
        proc.root_authority(),
        receipt.entry_stack as usize,
        initial_cwd,
        user,
    ) {
        diag_err("[ELFLOAD] enroll err=", error);
        return Err(error);
    }
    if let Some(user) = user {
        diag_hex("[ELFLOAD] enrolled_uid=", u64::from(user.uid()));
        diag_hex("[ELFLOAD] enrolled_gid=", u64::from(user.gid()));
    }
    diag_hex("[ELFLOAD] entry=", receipt.dispatch_entry);
    diag_hex("[ELFLOAD] sp=", receipt.entry_stack);
    Ok(())
}

/// Prepare only the retained main/interpreter image and its Linux initial stack.
///
/// No path lookup, ProcCap/provider fallback, process creation, set-entry,
/// enrollment, or publication is performed. The target owner must discard any
/// partial mappings on error and separately authorize a later commit. Neither
/// this receipt nor a successful preparation proves that any image executed.
/// Mapping permissions are the desired final rights; writes fill unpublished
/// backing and never request temporary writable executable mappings.
/// `execfn` is the caller's explicit resolved executable path for AT_EXECFN;
/// argv[0] is kept independently and never replaced with that path.
pub fn prepare_linux_elf_snapshot_image<T: LinuxElfImageTargetV1 + ?Sized>(
    target: &mut T,
    snapshot: &ResolvedLinuxElfSnapshot,
    stack: LinuxStackLayout,
    argv: &[&str],
    env: &[&str],
    execfn: &str,
) -> Result<LinuxElfLoadReceiptV1> {
    prepare_linux_elf_snapshot_image_with_ids(
        target,
        snapshot,
        stack,
        argv,
        env,
        execfn,
        Default::default(),
    )
}

/// Build the replacement stack from the exact credentials captured for this
/// request. This prepares bytes and does not change the process's privileges.
pub fn prepare_linux_elf_snapshot_image_with_ids<T: LinuxElfImageTargetV1 + ?Sized>(
    target: &mut T,
    snapshot: &ResolvedLinuxElfSnapshot,
    stack: LinuxStackLayout,
    argv: &[&str],
    env: &[&str],
    execfn: &str,
    ids: abi::linux_forward::LinuxAuxIdsV1,
) -> Result<LinuxElfLoadReceiptV1> {
    prepare_linux_elf_snapshot_image_with_hooks(
        target,
        snapshot,
        stack,
        argv,
        env,
        LinuxExecfnInputV1::Exact(execfn),
        LinuxElfLoadContextV1::StagedImage { ids },
    )
}

fn linux_elf_image_preview(elf_bytes: &[u8], load_bias: usize) -> Result<ElfLoadInfo> {
    let (_, entry, phoff, phentsize, phnum) = parse_elf_header(elf_bytes)?;
    let table = elf_bytes.get(phoff..).ok_or(Error::InvalidArgument)?;
    linux_elf_image_preview_fields(
        table,
        phentsize,
        phentsize,
        phnum,
        entry,
        phoff,
        elf_bytes.len(),
        parse_linux_interp_path(elf_bytes)?,
        load_bias,
    )
}

fn linux_elf_image_preview_fields(
    table: &[u8],
    stride: usize,
    phentsize: usize,
    phnum: usize,
    entry: u64,
    phoff: usize,
    file_len: usize,
    interp_path: Option<String>,
    load_bias: usize,
) -> Result<ElfLoadInfo> {
    let (base, _) = elf_load_bounds_for_file(table, 0, stride, phnum, file_len)?;
    let entry = (entry as usize)
        .checked_add(load_bias)
        .ok_or(Error::InvalidArgument)?;
    let phdr_addr = base
        .checked_add(load_bias)
        .and_then(|base| base.checked_add(phoff))
        .ok_or(Error::InvalidArgument)?;
    let phdr_end = phdr_addr
        .checked_add(phentsize.checked_mul(phnum).ok_or(Error::InvalidArgument)?)
        .ok_or(Error::InvalidArgument)?;
    let mut executable_entry = false;
    let mut mapped_phdr = false;
    for index in 0..phnum {
        let off = index * stride;
        if read_u32_le(table, off)? != PT_LOAD {
            continue;
        }
        let start = (read_u64_le(table, off + 16)? as usize)
            .checked_add(load_bias)
            .ok_or(Error::InvalidArgument)?;
        let end = start
            .checked_add(read_u64_le(table, off + 40)? as usize)
            .ok_or(Error::InvalidArgument)?;
        elf_segment_mapping(start, read_u64_le(table, off + 8)? as usize, end - start)?;
        executable_entry |=
            start <= entry && entry < end && read_u32_le(table, off + 4)? & PF_X != 0;
        mapped_phdr |= start <= phdr_addr && phdr_end <= end;
    }
    if entry == 0 || phdr_addr == 0 || !executable_entry || !mapped_phdr {
        return Err(Error::InvalidArgument);
    }
    Ok(ElfLoadInfo {
        entry,
        phdr_addr,
        phentsize,
        phnum,
        load_bias,
        interp_path,
    })
}

fn linux_elf_image_extent(elf_bytes: &[u8], load_bias: usize) -> Result<core::ops::Range<usize>> {
    let (_, _, phoff, phentsize, phnum) = parse_elf_header(elf_bytes)?;
    let (start, end) = elf_load_bounds(elf_bytes, phoff, phentsize, phnum)?;
    let start = start.checked_add(load_bias).ok_or(Error::InvalidArgument)?;
    let end = end
        .checked_add(load_bias)
        .and_then(|end| end.checked_add(PAGE_SIZE - 1))
        .ok_or(Error::InvalidArgument)?;
    Ok((start & !(PAGE_SIZE - 1))..(end & !(PAGE_SIZE - 1)))
}

fn image_extents_overlap(a: &core::ops::Range<usize>, b: &core::ops::Range<usize>) -> bool {
    a.start < b.end && b.start < a.end
}

fn linux_vdso_image(
    stack_start: usize,
    main: &core::ops::Range<usize>,
    interp: Option<&core::ops::Range<usize>>,
) -> Option<(usize, &'static [u8])> {
    let address = monotonic_vdso::placement(stack_start, main, interp)?;
    Some((address, monotonic_vdso::image()?))
}

fn install_linux_vdso<T: LinuxElfImageTargetV1 + ?Sized>(
    target: &mut T,
    vdso: Option<(usize, &[u8])>,
) -> Result<()> {
    if let Some((address, bytes)) = vdso {
        // Both targets initialize unpublished, privately owned pages under
        // their existing image-write authority with final user RX permissions.
        target.map_page(address, PagePerm::R | PagePerm::X)?;
        target.write(address, bytes)?;
    }
    Ok(())
}

fn validate_linux_elf_snapshot(snapshot: &ResolvedLinuxElfSnapshot) -> Result<()> {
    let elf_bytes = snapshot.main_bytes();
    if linux_elf_snapshot_digest_v1(elf_bytes, snapshot.interp_path(), snapshot.interp_bytes())
        != snapshot.digest()
    {
        return Err(Error::InvalidArgument);
    }
    Ok(())
}

fn prepare_linux_elf_snapshot_image_with_hooks<T: LinuxElfImageTargetV1 + ?Sized>(
    target: &mut T,
    snapshot: &ResolvedLinuxElfSnapshot,
    stack: LinuxStackLayout,
    argv: &[&str],
    env: &[&str],
    execfn: LinuxExecfnInputV1<'_>,
    context: LinuxElfLoadContextV1,
) -> Result<LinuxElfLoadReceiptV1> {
    validate_linux_elf_snapshot(snapshot)?;
    prepare_validated_linux_elf_image(target, snapshot, stack, argv, env, execfn, context)
}

fn prepare_validated_linux_elf_image<T: LinuxElfImageTargetV1 + ?Sized>(
    target: &mut T,
    snapshot: &ResolvedLinuxElfSnapshot,
    stack: LinuxStackLayout,
    argv: &[&str],
    env: &[&str],
    execfn: LinuxExecfnInputV1<'_>,
    context: LinuxElfLoadContextV1,
) -> Result<LinuxElfLoadReceiptV1> {
    let elf_bytes = snapshot.main_bytes();
    validate_retained_linux_interp(elf_bytes, snapshot.interp_path(), snapshot.interp_bytes())?;
    context.diag_hex("[ELFLOAD] pid=", context.pid().unwrap_or(0) as u64);
    context.diag_hex("[ELFLOAD] bytes=", elf_bytes.len() as u64);
    let (e_type, _, phoff, phentsize, phnum) = parse_elf_header(elf_bytes)?;
    let (min, max) = elf_load_bounds(elf_bytes, phoff, phentsize, phnum)?;
    let main_bias = linux_main_load_bias(e_type, min, max)?;
    let main_info = linux_elf_image_preview(elf_bytes, main_bias)?;
    let main_extent = linux_elf_image_extent(elf_bytes, main_bias)?;
    prepare_linux_elf_layout(
        target,
        stack,
        argv,
        env,
        execfn,
        context,
        main_info,
        main_extent,
        snapshot.interp_bytes(),
        |target| load_elf_segments_to_target(target, elf_bytes, main_bias, false, context),
    )
}

fn prepare_linux_elf_layout<T: LinuxElfImageTargetV1 + ?Sized>(
    target: &mut T,
    stack: LinuxStackLayout,
    argv: &[&str],
    env: &[&str],
    execfn: LinuxExecfnInputV1<'_>,
    context: LinuxElfLoadContextV1,
    main_info: ElfLoadInfo,
    main_extent: core::ops::Range<usize>,
    interp_bytes: Option<&[u8]>,
    load_main: impl FnOnce(&mut T) -> Result<ElfLoadInfo>,
) -> Result<LinuxElfLoadReceiptV1> {
    let stack_extent = stack.start()..stack.end();
    if image_extents_overlap(&main_extent, &stack_extent) {
        return Err(Error::InvalidArgument);
    }
    let interp = if let Some(bytes) = interp_bytes {
        let (kind, _, off, size, count) = parse_elf_header(bytes)?;
        let (min, max) = elf_load_bounds(bytes, off, size, count)?;
        let bias = linux_interp_load_bias(kind, min, max)?;
        let info = linux_elf_image_preview(bytes, bias)?;
        let extent = linux_elf_image_extent(bytes, bias)?;
        if bias == 0
            || image_extents_overlap(&extent, &main_extent)
            || image_extents_overlap(&extent, &stack_extent)
        {
            return Err(Error::InvalidArgument);
        }
        Some((bytes, info, extent))
    } else {
        None
    };
    let at_base = interp
        .as_ref()
        .map_or(0, |(_, info, _)| info.load_bias as u64);
    let vdso = linux_vdso_image(
        stack.start(),
        &main_extent,
        interp.as_ref().map(|item| &item.2),
    );
    let vdso_extent = vdso.map(|(address, _)| address..address + 4096);
    let interp_extent = interp.as_ref().map(|item| item.2.clone());
    let none = 0..0;
    let libos = linux_libos_image::plan(
        &[
            &main_extent,
            &stack_extent,
            interp_extent.as_ref().unwrap_or(&none),
            vdso_extent.as_ref().unwrap_or(&none),
        ],
        context,
    )
    .map_err(|error| {
        context.diag_err("[ELFLOAD] libos_plan err=", error);
        error
    })?;
    // Build/validate the exact stack bytes before the first mapping effect.
    let (sp, stack_image) = build_linux_initial_stack_image(LinuxInitialStackInput {
        ids: context.aux_ids(),
        stack,
        argv,
        env,
        execfn,
        entry: main_info.entry,
        phdr_addr: main_info.phdr_addr,
        e_phentsize: main_info.phentsize,
        e_phnum: main_info.phnum,
        at_base,
        vdso_address: vdso.map(|(address, _)| address),
    })
    .map_err(|error| {
        context.diag_err("[ELFLOAD] build_stack err=", error);
        error
    })?;
    let loaded_main = load_main(target).map_err(|error| {
        context.diag_err("[ELFLOAD] main_load err=", error);
        error
    })?;
    if loaded_main != main_info {
        return Err(Error::InvalidArgument);
    }
    context.diag_hex("[ELFLOAD] main_entry=", main_info.entry as u64);
    context.diag_hex("[ELFLOAD] main_phdr=", main_info.phdr_addr as u64);
    if let Some((bytes, info, _)) = interp.as_ref() {
        if let Some(path) = main_info.interp_path.as_ref() {
            context.diag_strln("[ELFLOAD] interp_path=", path.as_str());
        }
        context.diag_hex("[ELFLOAD] interp_bytes=", bytes.len() as u64);
        let loaded = load_elf_segments_to_target(target, bytes, info.load_bias, false, context)
            .map_err(|error| {
                context.diag_err("[ELFLOAD] interp_load err=", error);
                error
            })?;
        if loaded != *info {
            return Err(Error::InvalidArgument);
        }
        context.diag_hex("[ELFLOAD] interp_entry=", info.entry as u64);
        context.diag_hex("[ELFLOAD] at_base=", at_base);
    }
    install_linux_vdso(target, vdso)?;
    let libos_entry = linux_libos_image::install(target, libos, context).map_err(|error| {
        context.diag_err("[ELFLOAD] libos_load err=", error);
        error
    })?;
    map_linux_stack_to_target(target, stack, context).map_err(|error| {
        context.diag_err("[ELFLOAD] map_stack err=", error);
        error
    })?;
    target.write(sp, &stack_image).map_err(|error| {
        context.diag_err("[ELFLOAD] build_stack err=", error);
        error
    })?;
    let entry_sp = if cfg!(target_arch = "x86_64") {
        sp.checked_add(8).ok_or(Error::InvalidArgument)?
    } else {
        sp
    };
    Ok(LinuxElfLoadReceiptV1 {
        main_load_bias: main_info.load_bias as u64,
        main_entry: main_info.entry as u64,
        interpreter_load_bias: at_base,
        // The libOS image, when mapped, continues at the original entry.
        dispatch_entry: libos_entry.unwrap_or(
            interp
                .as_ref()
                .map_or(main_info.entry, |(_, info, _)| info.entry),
        ) as u64,
        entry_stack: entry_sp as u64,
    })
}

fn validate_retained_linux_interp(
    elf_bytes: &[u8],
    retained_interp_path: Option<&str>,
    retained_interp_bytes: Option<&[u8]>,
) -> Result<()> {
    let parsed_interp_path = parse_linux_interp_path(elf_bytes)?;
    if parsed_interp_path.as_deref() != retained_interp_path
        || retained_interp_path.is_some() != retained_interp_bytes.is_some()
    {
        return Err(Error::InvalidArgument);
    }
    if let Some(bytes) = retained_interp_bytes {
        parse_elf_header(bytes)?;
    }
    Ok(())
}

fn linux_main_load_bias(e_type: u16, min_vaddr: usize, max_vaddr: usize) -> Result<usize> {
    #[cfg(target_arch = "aarch64")]
    {
        if e_type == ET_DYN && LINUX_LOAD_BASE >= min_vaddr {
            let bias = LINUX_LOAD_BASE - min_vaddr;
            let end = max_vaddr.saturating_add(bias);
            if end >= LINUX_LOAD_LIMIT {
                return Err(Error::InvalidArgument);
            }
            return Ok(bias);
        }
    }
    #[cfg(not(target_arch = "aarch64"))]
    let _ = (e_type, min_vaddr, max_vaddr);
    Ok(0)
}

fn linux_interp_load_bias(e_type: u16, min_vaddr: usize, max_vaddr: usize) -> Result<usize> {
    #[cfg(target_arch = "aarch64")]
    {
        if e_type == ET_DYN && LINUX_INTERP_BASE >= min_vaddr {
            let bias = LINUX_INTERP_BASE - min_vaddr;
            let end = max_vaddr.saturating_add(bias);
            if end >= LINUX_LOAD_BASE {
                return Err(Error::InvalidArgument);
            }
            return Ok(bias);
        }
    }
    #[cfg(not(target_arch = "aarch64"))]
    let _ = (e_type, min_vaddr, max_vaddr);
    Ok(0)
}

#[inline]
fn exo_get_page(proc_cap: &ProcCap, vaddr: usize, perm: PagePerm) -> Result<*mut u8> {
    // 外部プロバイダがあればそれを使用
    if let Some(provider) = unsafe { GET_PAGE_PROVIDER } {
        return provider(proc_cap, vaddr, perm);
    }

    // デフォルトの実装: カーネルに匿名ページの割当＋マップを委譲する
    // POSIX風のビット: R=0x1, W=0x2, X=0x4
    let mut posix_perm = 0u32;
    if perm.contains(PagePerm::R) {
        posix_perm |= 0x1;
    }
    if perm.contains(PagePerm::W) {
        posix_perm |= 0x2;
    }
    if perm.contains(PagePerm::X) {
        posix_perm |= 0x4;
    }
    // Xのみ指定された場合はRを補完
    if (posix_perm & 0x4) != 0 && (posix_perm & 0x1) == 0 {
        posix_perm |= 0x1;
    }

    lc_linux_loader::exo_alloc_and_map(
        proc_cap.root_authority(),
        vaddr,
        libos_common::cap::Perm::from_bits_truncate(posix_perm),
    )?;
    Ok(vaddr as *mut u8)
}

// 64-bit ELF 定数
#[cfg(test)]
const EI_CLASS: usize = 4;
#[cfg(test)]
const EI_DATA: usize = 5;
#[cfg(test)]
const ELFCLASS64: u8 = 2;
#[cfg(test)]
const ELFDATA2LSB: u8 = 1;
#[cfg(test)]
const ET_EXEC: u16 = 2;
#[cfg(any(test, target_arch = "aarch64"))]
const ET_DYN: u16 = 3;
const PT_LOAD: u32 = 1;
const PT_DYNAMIC: u32 = 2;
const PT_INTERP: u32 = 3;
const PF_X: u32 = 1;
const PF_W: u32 = 2;
const PF_R: u32 = 4;

// --- Linux initial stack builder (argc/argv/envp/auxv) ---

const LINUX_AT_NULL: u64 = 0;
const LINUX_AT_PHDR: u64 = 3;
const LINUX_AT_PHENT: u64 = 4;
const LINUX_AT_PHNUM: u64 = 5;
const LINUX_AT_PAGESZ: u64 = 6;
const LINUX_AT_BASE: u64 = 7;
const LINUX_AT_FLAGS: u64 = 8;
const LINUX_AT_ENTRY: u64 = 9;
const LINUX_AT_PLATFORM: u64 = 15;
const LINUX_AT_HWCAP: u64 = 16;
const LINUX_AT_CLKTCK: u64 = 17;
const LINUX_AT_RANDOM: u64 = 25;
const LINUX_AT_HWCAP2: u64 = 26;
const LINUX_AT_SYSINFO_EHDR: u64 = 33;
const LINUX_AT_MINSIGSTKSZ: u64 = 51;
const LINUX_AARCH64_HWCAP_FP: u64 = 1u64 << 0;
const LINUX_AARCH64_HWCAP_ASIMD: u64 = 1u64 << 1;
const LINUX_AARCH64_HWCAP_SHA1: u64 = 1 << 5;
const LINUX_AARCH64_HWCAP_ATOMICS: u64 = 1 << 8;
const LINUX_AARCH64_HWCAP_SHA2: u64 = 1u64 << 6;
const LINUX_AARCH64_HWCAP_CRC32: u64 = 1 << 7;
const LINUX_AARCH64_MINSIGSTKSZ: u64 = 0x1400;

#[inline]
fn linux_auxv_page_size() -> u64 {
    if cfg!(target_arch = "aarch64") {
        LINUX_VM_PAGE_SIZE as u64
    } else {
        PAGE_SIZE as u64
    }
}

#[inline]
fn linux_auxv_hwcap() -> u64 {
    if cfg!(target_arch = "aarch64") {
        #[cfg(all(target_arch = "aarch64", target_os = "none", not(test)))]
        let features = kagiroi_rt::aarch64_el0_features();
        #[cfg(not(all(target_arch = "aarch64", target_os = "none", not(test))))]
        let features = 0;
        linux_aarch64_hwcap(features)
    } else {
        0
    }
}

fn linux_aarch64_hwcap(features: u64) -> u64 {
    use abi::version::*;
    let mut mask = LINUX_AARCH64_HWCAP_FP | LINUX_AARCH64_HWCAP_ASIMD;
    for (native, linux) in [
        (EXO_ABI_FEATURE_AARCH64_EL0_SHA1, LINUX_AARCH64_HWCAP_SHA1),
        (EXO_ABI_FEATURE_AARCH64_EL0_SHA256, LINUX_AARCH64_HWCAP_SHA2),
        (EXO_ABI_FEATURE_AARCH64_EL0_CRC32, LINUX_AARCH64_HWCAP_CRC32),
        (EXO_ABI_FEATURE_AARCH64_EL0_LSE, LINUX_AARCH64_HWCAP_ATOMICS),
    ] {
        if features & native != 0 {
            mask |= linux;
        }
    }
    mask
}

#[inline]
fn linux_auxv_platform_bytes() -> Option<&'static [u8]> {
    if cfg!(target_arch = "aarch64") {
        Some(b"aarch64")
    } else {
        None
    }
}

#[inline]
fn linux_auxv_minsigstksz() -> Option<u64> {
    if cfg!(target_arch = "aarch64") {
        Some(LINUX_AARCH64_MINSIGSTKSZ)
    } else {
        None
    }
}

#[derive(Clone, Copy)]
struct LinuxAuxvInput {
    ids: abi::linux_forward::LinuxAuxIdsV1,
    vdso_address: Option<usize>,
    phdr_addr: usize,
    e_phentsize: usize,
    e_phnum: usize,
    page_size: u64,
    at_base: u64,
    entry: usize,
    rand_addr: usize,
    execfn_addr: usize,
    platform_addr: Option<usize>,
}

#[derive(Clone, Copy)]
enum LinuxExecfnInputV1<'a> {
    // Established initial-Proc image bytes, selected explicitly by that caller.
    Argv0,
    Exact(&'a str),
}

struct LinuxInitialStackInput<'a> {
    ids: abi::linux_forward::LinuxAuxIdsV1,
    vdso_address: Option<usize>,
    stack: LinuxStackLayout,
    argv: &'a [&'a str],
    env: &'a [&'a str],
    execfn: LinuxExecfnInputV1<'a>,
    entry: usize,
    phdr_addr: usize,
    e_phentsize: usize,
    e_phnum: usize,
    at_base: u64,
}

fn build_linux_auxv(input: LinuxAuxvInput) -> Vec<(u64, u64)> {
    let LinuxAuxvInput {
        ids,
        vdso_address,
        phdr_addr,
        e_phentsize,
        e_phnum,
        page_size,
        at_base,
        entry,
        rand_addr,
        execfn_addr,
        platform_addr,
    } = input;
    let mut auxv: Vec<(u64, u64)> = Vec::with_capacity(22);
    auxv.push((LINUX_AT_PHDR, phdr_addr as u64));
    auxv.push((LINUX_AT_PHENT, e_phentsize as u64));
    auxv.push((LINUX_AT_PHNUM, e_phnum as u64));
    auxv.push((LINUX_AT_FLAGS, 0));
    auxv.push((LINUX_AT_UID, u64::from(ids.uid)));
    auxv.push((LINUX_AT_EUID, u64::from(ids.euid)));
    auxv.push((LINUX_AT_GID, u64::from(ids.gid)));
    auxv.push((LINUX_AT_EGID, u64::from(ids.egid)));
    auxv.push((LINUX_AT_HWCAP, linux_auxv_hwcap()));
    auxv.push((LINUX_AT_CLKTCK, 100));
    auxv.push((LINUX_AT_PAGESZ, page_size));
    if at_base != 0 {
        auxv.push((LINUX_AT_BASE, at_base));
    }
    auxv.push((LINUX_AT_ENTRY, entry as u64));
    auxv.push((
        LINUX_AT_SECURE,
        u64::from(ids.uid != ids.euid || ids.gid != ids.egid),
    ));
    auxv.push((LINUX_AT_RANDOM, rand_addr as u64));
    auxv.push((LINUX_AT_HWCAP2, 0));
    auxv.push((LINUX_AT_EXECFN, execfn_addr as u64));
    if let Some(addr) = platform_addr {
        auxv.push((LINUX_AT_PLATFORM, addr as u64));
    }
    if let Some(minsigstksz) = linux_auxv_minsigstksz() {
        auxv.push((LINUX_AT_MINSIGSTKSZ, minsigstksz));
    }
    if let Some(address) = vdso_address {
        auxv.push((LINUX_AT_SYSINFO_EHDR, address as u64));
    }
    auxv.push((LINUX_AT_NULL, 0));
    auxv
}

/// The argument and environment strings a new Linux image starts with,
/// counted by their lengths as the ABI counts them, as one budget. No single string is limited: a
/// shell command (`bash -c '<command>'`) is one argument. The budget is what
/// an exec can deliver (`abi::image_replacement::MAX_ARGV_BYTES_V2` plus
/// `MAX_ENV_BYTES_V1`); a spawn request is held to the same sum, so that the
/// initial stack image (`LINUX_INITIAL_STACK_IMAGE_BYTES`) always holds it.
/// Linux allows 128 KiB per string and a quarter of the stack in all; a
/// larger budget needs a larger exec input in the ABI first.
pub(crate) const LINUX_STARTUP_STRING_BYTES: usize =
    abi::image_replacement::MAX_ARGV_BYTES_V2 + abi::image_replacement::MAX_ENV_BYTES_V1;

/// The initial stack image: the startup strings, the executable's name
/// (up to 4096 bytes), the platform string, the random bytes, and the
/// pointer and auxiliary-vector words.
const LINUX_INITIAL_STACK_IMAGE_BYTES: usize = 32 * 1024;

/// Linux callers can move lengthy compiler arguments into a response file on E2BIG.
pub(crate) fn validate_linux_startup_strings(
    argv: &[&str],
    env: &[&str],
) -> core::result::Result<(), i32> {
    argv.first()
        .filter(|name| !name.is_empty())
        .ok_or(abi::errno::EINVAL as i32)?;
    if argv
        .iter()
        .chain(env)
        .any(|item| item.as_bytes().contains(&0))
    {
        return Err(abi::errno::EINVAL as i32);
    }
    let bytes = argv
        .iter()
        .chain(env)
        .try_fold(0usize, |sum, item| sum.checked_add(item.len()));
    if bytes.is_none_or(|bytes| bytes > LINUX_STARTUP_STRING_BYTES) {
        return Err(abi::errno::E2BIG as i32);
    }
    Ok(())
}

fn build_linux_initial_stack_image(input: LinuxInitialStackInput<'_>) -> Result<(usize, Vec<u8>)> {
    build_linux_stack_with_random(input, fresh_linux_stack_random)
}

#[cfg(not(test))]
fn fresh_linux_stack_random(output: &mut [u8]) -> Result<()> {
    kagiroi_rt::sys::random_bytes_v1(output).map_err(|_| Error::IOError)
}

// Reference-model tests compare complete images. Supply identical controlled
// bytes only in that test build; the guest always calls the kernel.
#[cfg(test)]
fn fresh_linux_stack_random(output: &mut [u8]) -> Result<()> {
    output.fill(0xa5);
    Ok(())
}

fn build_linux_stack_with_random(
    input: LinuxInitialStackInput<'_>,
    fill_random: impl FnOnce(&mut [u8]) -> Result<()>,
) -> Result<(usize, Vec<u8>)> {
    let LinuxInitialStackInput {
        ids,
        vdso_address,
        stack,
        argv,
        env,
        execfn,
        entry,
        phdr_addr,
        e_phentsize,
        e_phnum,
        at_base,
    } = input;
    // Keep it small: build within a bounded image and copy once.
    const MAX_IMAGE: usize = LINUX_INITIAL_STACK_IMAGE_BYTES;
    const RANDOM_LEN: usize = 16;

    validate_linux_startup_strings(argv, env).map_err(|_| Error::InvalidArgument)?;
    if argv
        .len()
        .checked_add(env.len())
        .is_none_or(|n| n > MAX_IMAGE / 8)
    {
        return Err(Error::InvalidArgument);
    }
    if entry == 0 || phdr_addr == 0 || e_phentsize == 0 || e_phnum == 0 {
        return Err(Error::InvalidArgument);
    }
    if let LinuxExecfnInputV1::Exact(path) = execfn {
        if path.is_empty() || path.len() > 4096 || path.as_bytes().contains(&0) {
            return Err(Error::InvalidArgument);
        }
    }

    let stack_top = stack.top();
    if stack_top < 0x1000 {
        return Err(Error::InvalidArgument);
    }

    // Layout data region near the top: strings + random bytes.
    let mut cursor = stack_top;
    let mut argv_addrs: Vec<usize> = Vec::with_capacity(argv.len());
    for arg in argv.iter() {
        let bytes = arg.as_bytes();
        cursor = cursor.saturating_sub(bytes.len() + 1);
        if cursor < 0x1000 {
            return Err(Error::InvalidArgument);
        }
        argv_addrs.push(cursor);
    }
    let mut env_addrs: Vec<usize> = Vec::with_capacity(env.len());
    for item in env.iter() {
        let bytes = item.as_bytes();
        cursor = cursor.saturating_sub(bytes.len() + 1);
        if cursor < 0x1000 {
            return Err(Error::InvalidArgument);
        }
        env_addrs.push(cursor);
    }
    let execfn_addr = match execfn {
        LinuxExecfnInputV1::Argv0 => *argv_addrs.first().ok_or(Error::InvalidArgument)?,
        LinuxExecfnInputV1::Exact(path) => {
            cursor = cursor
                .checked_sub(path.len() + 1)
                .ok_or(Error::InvalidArgument)?;
            if cursor < 0x1000 {
                return Err(Error::InvalidArgument);
            }
            cursor
        }
    };
    let platform_bytes = linux_auxv_platform_bytes();
    let platform_addr = if let Some(bytes) = platform_bytes {
        if bytes.is_empty() || bytes.len() > 32 {
            return Err(Error::InvalidArgument);
        }
        cursor = cursor.saturating_sub(bytes.len() + 1);
        if cursor < 0x1000 {
            return Err(Error::InvalidArgument);
        }
        Some(cursor)
    } else {
        None
    };
    let rand_addr = cursor.saturating_sub(RANDOM_LEN);
    if rand_addr < 0x1000 {
        return Err(Error::InvalidArgument);
    }

    // Word region ends below data region (16B aligned); we may shift by 8B to get RSP%16==8.
    let words_end = rand_addr & !0xFusize;

    let argc: u64 = argv_addrs.len() as u64;
    let envc: u64 = env_addrs.len() as u64;

    let page_size = linux_auxv_page_size();
    if page_size == 0 {
        return Err(Error::InvalidArgument);
    }
    let auxv = build_linux_auxv(LinuxAuxvInput {
        ids,
        vdso_address,
        phdr_addr,
        e_phentsize,
        e_phnum,
        page_size,
        at_base,
        entry,
        rand_addr,
        execfn_addr,
        platform_addr,
    });

    // Words: argc + argv pointers + NULL + envp pointers + NULL + auxv pairs
    let words = 1usize + (argc as usize + 1) + (envc as usize + 1) + (auxv.len() * 2);
    let words_bytes = words.saturating_mul(8);

    let sp = words_end.saturating_sub(words_bytes);
    // x86_64 は RSP%16==8、AArch64 は SP%16==0。
    #[cfg(target_arch = "x86_64")]
    let sp = if sp & 0xF == 0 {
        sp.saturating_sub(8)
    } else {
        sp
    };
    #[cfg(target_arch = "aarch64")]
    let sp = sp & !0xFusize;

    let total = stack_top.saturating_sub(sp);
    if total == 0 || total > MAX_IMAGE || !stack.contains_image(sp, total) {
        return Err(Error::InvalidArgument);
    }

    let mut buf = vec![0; total];

    // Write argv strings
    for (arg, &addr) in argv.iter().zip(argv_addrs.iter()) {
        let bytes = arg.as_bytes();
        let off = addr.saturating_sub(sp);
        if off + bytes.len() + 1 > buf.len() {
            return Err(Error::InvalidArgument);
        }
        buf[off..off + bytes.len()].copy_from_slice(bytes);
        buf[off + bytes.len()] = 0;
    }

    // Write env strings
    for (item, &addr) in env.iter().zip(env_addrs.iter()) {
        let bytes = item.as_bytes();
        let off = addr.saturating_sub(sp);
        if off + bytes.len() + 1 > buf.len() {
            return Err(Error::InvalidArgument);
        }
        buf[off..off + bytes.len()].copy_from_slice(bytes);
        buf[off + bytes.len()] = 0;
    }
    if let LinuxExecfnInputV1::Exact(path) = execfn {
        let off = execfn_addr.checked_sub(sp).ok_or(Error::InvalidArgument)?;
        if off
            .checked_add(path.len() + 1)
            .is_none_or(|end| end > buf.len())
        {
            return Err(Error::InvalidArgument);
        }
        buf[off..off + path.len()].copy_from_slice(path.as_bytes());
        buf[off + path.len()] = 0;
    }
    if let (Some(bytes), Some(addr)) = (platform_bytes, platform_addr) {
        let off = addr.saturating_sub(sp);
        if off + bytes.len() + 1 > buf.len() {
            return Err(Error::InvalidArgument);
        }
        buf[off..off + bytes.len()].copy_from_slice(bytes);
        buf[off + bytes.len()] = 0;
    }

    let rand_off = rand_addr.checked_sub(sp).ok_or(Error::InvalidArgument)?;
    let random = buf
        .get_mut(rand_off..rand_off + RANDOM_LEN)
        .ok_or(Error::InvalidArgument)?;
    fill_random(random)?;

    // Helper to write u64 little-endian into the buffer
    let mut write_u64 = |index: usize, value: u64| -> Result<()> {
        let off = index.saturating_mul(8);
        if off + 8 > buf.len() {
            return Err(Error::InvalidArgument);
        }
        buf[off..off + 8].copy_from_slice(&value.to_le_bytes());
        Ok(())
    };

    let mut w = 0usize;
    write_u64(w, argc)?;
    w += 1;
    for &addr in argv_addrs.iter() {
        write_u64(w, addr as u64)?;
        w += 1;
    }
    write_u64(w, 0)?;
    w += 1;
    for &addr in env_addrs.iter() {
        write_u64(w, addr as u64)?;
        w += 1;
    }
    write_u64(w, 0)?;
    w += 1;
    // auxv (pairs)
    for (k, v) in auxv.iter() {
        write_u64(w, *k)?;
        w += 1;
        write_u64(w, *v)?;
        w += 1;
    }

    Ok((sp, buf))
}

#[cfg(test)]
mod linux_loader_auxv_tests {
    use super::*;

    fn auxv_get(auxv: &[(u64, u64)], key: u64) -> Option<u64> {
        auxv.iter()
            .find_map(|(k, v)| if *k == key { Some(*v) } else { None })
    }

    #[test]
    fn each_stack_uses_the_supplied_entropy_and_refuses_an_unavailable_source() {
        let make = || LinuxInitialStackInput {
            ids: Default::default(),
            vdso_address: None,
            stack: LinuxStackLayout::for_target(0x7fff_eff0, 16).unwrap(),
            argv: &["fixture"],
            env: &[],
            execfn: LinuxExecfnInputV1::Argv0,
            entry: 0x400000,
            phdr_addr: 0x400040,
            e_phentsize: 56,
            e_phnum: 1,
            at_base: 0,
        };
        let image = |tag: u8| {
            build_linux_stack_with_random(make(), |bytes| {
                assert_eq!(bytes.len(), 16);
                bytes.fill(tag);
                Ok(())
            })
            .unwrap()
        };
        let (sp, a) = image(1);
        let (_, b) = image(2);
        let word = |at: usize| u64::from_le_bytes(a[at - sp..at - sp + 8].try_into().unwrap());
        // argc, argv[0], NULL, envp terminator, then the auxiliary vector.
        let address = (sp + 32..sp + a.len() - 16)
            .step_by(16)
            .find(|at| word(*at) == LINUX_AT_RANDOM)
            .unwrap();
        let offset = word(address + 8) as usize - sp;
        assert!(a[offset..offset + 16].iter().all(|v| *v == 1));
        assert!(b[offset..offset + 16].iter().all(|v| *v == 2));
        assert!(matches!(
            build_linux_stack_with_random(make(), |_| Err(Error::IOError)),
            Err(Error::IOError)
        ));
    }

    #[test]
    fn initial_proc_execfn_mode_reuses_the_existing_argv0_stack_bytes() {
        let (sp, bytes) = build_linux_initial_stack_image(LinuxInitialStackInput {
            ids: Default::default(),
            vdso_address: None,
            stack: LinuxStackLayout::for_target(0x7fff_eff0, 16).unwrap(),
            argv: &["highlight"],
            env: &[],
            execfn: LinuxExecfnInputV1::Argv0,
            entry: 0x400000,
            phdr_addr: 0x400040,
            e_phentsize: 56,
            e_phnum: 1,
            at_base: 0,
        })
        .unwrap();
        let word = |address: usize| {
            u64::from_le_bytes(bytes[address - sp..address - sp + 8].try_into().unwrap())
        };
        let argv0 = word(sp + 8);
        let execfn = (sp + 4 * 8..)
            .step_by(16)
            .find_map(|address| (word(address) == LINUX_AT_EXECFN).then(|| word(address + 8)))
            .unwrap();
        assert_eq!(execfn, argv0);
        assert_eq!(
            bytes
                .windows(b"highlight\0".len())
                .filter(|bytes| *bytes == b"highlight\0")
                .count(),
            1
        );
    }

    #[test]
    fn selected_user_matches_all_initial_linux_ids() {
        for (euid, egid, secure) in [(1000, 1001, 0), (1002, 1001, 1), (1000, 1002, 1)] {
            let auxv = build_linux_auxv(LinuxAuxvInput {
                ids: abi::linux_forward::LinuxAuxIdsV1 {
                    uid: 1000,
                    euid,
                    gid: 1001,
                    egid,
                },
                vdso_address: Some(0x7000),
                phdr_addr: 0x0031_0000_0040,
                e_phentsize: 56,
                e_phnum: 9,
                page_size: 0x1000,
                at_base: 0,
                entry: 0x0031_0003_7340,
                rand_addr: 0x37ff_fee0,
                execfn_addr: 0x37ff_fef0,
                platform_addr: None,
            });

            for (key, expected) in [
                (LINUX_AT_UID, 1000),
                (LINUX_AT_EUID, u64::from(euid)),
                (LINUX_AT_GID, 1001),
                (LINUX_AT_EGID, u64::from(egid)),
                (LINUX_AT_SECURE, secure),
            ] {
                assert_eq!(auxv_get(&auxv, key), Some(expected));
            }
        }
    }

    #[test]
    fn auxv_contains_core_linux_entries() {
        let auxv = build_linux_auxv(LinuxAuxvInput {
            ids: Default::default(),
            vdso_address: Some(0x7000),
            phdr_addr: 0x0031_0000_0040,
            e_phentsize: 56,
            e_phnum: 9,
            page_size: 0x1000,
            at_base: 0,
            entry: 0x0031_0003_7340,
            rand_addr: 0x37ff_fee0,
            execfn_addr: 0x37ff_fef0,
            platform_addr: None,
        });

        assert_eq!(auxv_get(&auxv, LINUX_AT_PHDR), Some(0x0031_0000_0040));
        assert_eq!(auxv_get(&auxv, LINUX_AT_PHENT), Some(56));
        assert_eq!(auxv_get(&auxv, LINUX_AT_PHNUM), Some(9));
        assert_eq!(auxv_get(&auxv, LINUX_AT_PAGESZ), Some(0x1000));
        assert_eq!(auxv_get(&auxv, LINUX_AT_ENTRY), Some(0x0031_0003_7340));
        assert_eq!(auxv_get(&auxv, LINUX_AT_RANDOM), Some(0x37ff_fee0));
        assert_eq!(auxv_get(&auxv, LINUX_AT_EXECFN), Some(0x37ff_fef0));
        assert_eq!(auxv_get(&auxv, LINUX_AT_SYSINFO_EHDR), Some(0x7000));
        assert_eq!(auxv.last(), Some(&(LINUX_AT_NULL, 0)));
    }

    #[test]
    fn auxv_at_base_is_optional() {
        let with_base = build_linux_auxv(LinuxAuxvInput {
            ids: Default::default(),
            vdso_address: None,
            phdr_addr: 0x1000,
            e_phentsize: 56,
            e_phnum: 3,
            page_size: 0x1000,
            at_base: 0x3000_0000,
            entry: 0x2000,
            rand_addr: 0x4000,
            execfn_addr: 0x5000,
            platform_addr: None,
        });
        let without_base = build_linux_auxv(LinuxAuxvInput {
            ids: Default::default(),
            vdso_address: None,
            phdr_addr: 0x1000,
            e_phentsize: 56,
            e_phnum: 3,
            page_size: 0x1000,
            at_base: 0,
            entry: 0x2000,
            rand_addr: 0x4000,
            execfn_addr: 0x5000,
            platform_addr: None,
        });

        assert_eq!(auxv_get(&with_base, LINUX_AT_BASE), Some(0x3000_0000));
        assert_eq!(auxv_get(&without_base, LINUX_AT_BASE), None);
    }

    #[test]
    fn linux_extensions_follow_independent_boot_guarantees() {
        use abi::version::*;
        let base = LINUX_AARCH64_HWCAP_FP | LINUX_AARCH64_HWCAP_ASIMD;
        assert_eq!(linux_aarch64_hwcap(0), base);
        for (native, linux) in [
            (EXO_ABI_FEATURE_AARCH64_EL0_SHA1, 1 << 5),
            (EXO_ABI_FEATURE_AARCH64_EL0_SHA256, 1 << 6),
            (EXO_ABI_FEATURE_AARCH64_EL0_CRC32, 1 << 7),
            (EXO_ABI_FEATURE_AARCH64_EL0_LSE, 1 << 8),
        ] {
            assert_eq!(linux_aarch64_hwcap(native), base | linux);
        }
    }

    #[test]
    fn auxv_aarch64_contract_is_conservative() {
        const LINUX_AARCH64_HWCAP_ATOMICS: u64 = 1u64 << 8;
        let platform_addr = 0x7000usize;
        let auxv = build_linux_auxv(LinuxAuxvInput {
            ids: Default::default(),
            vdso_address: None,
            phdr_addr: 0x1000,
            e_phentsize: 56,
            e_phnum: 3,
            page_size: 0x1000,
            at_base: 0,
            entry: 0x2000,
            rand_addr: 0x4000,
            execfn_addr: 0x5000,
            platform_addr: if cfg!(target_arch = "aarch64") {
                Some(platform_addr)
            } else {
                None
            },
        });
        let hwcap = auxv_get(&auxv, LINUX_AT_HWCAP).unwrap();

        if cfg!(target_arch = "aarch64") {
            assert_eq!(hwcap & LINUX_AARCH64_HWCAP_FP, LINUX_AARCH64_HWCAP_FP);
            assert_eq!(hwcap & LINUX_AARCH64_HWCAP_ASIMD, LINUX_AARCH64_HWCAP_ASIMD);
            assert_eq!(hwcap & LINUX_AARCH64_HWCAP_ATOMICS, 0);
            assert_eq!(
                auxv_get(&auxv, LINUX_AT_PLATFORM),
                Some(platform_addr as u64)
            );
            assert_eq!(
                auxv_get(&auxv, LINUX_AT_MINSIGSTKSZ),
                Some(LINUX_AARCH64_MINSIGSTKSZ)
            );
        } else {
            assert_eq!(hwcap, 0);
            assert_eq!(auxv_get(&auxv, LINUX_AT_PLATFORM), None);
            assert_eq!(auxv_get(&auxv, LINUX_AT_MINSIGSTKSZ), None);
        }
    }
}
