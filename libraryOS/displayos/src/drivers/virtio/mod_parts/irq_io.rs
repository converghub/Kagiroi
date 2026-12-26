fn register_irq_cap(cap: Capability) {
    // Capability は packed なのでフィールド読み出しは unaligned で行う
    let res_id = unsafe { core::ptr::read_unaligned(core::ptr::addr_of!(cap.res_id)) };
    let res = ResId::new(res_id);
    {
        let mut slot = IRQ_CAP.lock();
        *slot = Some(cap);
    }
    let irq_line = res.payload() & 0xFF;
    VIRTIO_IRQ_LINE.store(irq_line, AtomicOrdering::Release);
    IRQ_BOUND.store(false, AtomicOrdering::Release);
}

fn bind_irq_ring() {
    let cap = {
        let guard = IRQ_CAP.lock();
        *guard
    };

    if let Some(capability) = cap {
        if IRQ_BOUND
            .compare_exchange(false, true, AtomicOrdering::SeqCst, AtomicOrdering::SeqCst)
            .is_err()
        {
            return;
        }

        static BIND_ATTEMPTS: AtomicU32 = AtomicU32::new(0);
        let attempt = BIND_ATTEMPTS.fetch_add(1, AtomicOrdering::Relaxed) + 1;

        unsafe {
            VIRTIO_IRQ_RING.ring.reset();
        }

        let ring_ptr = &VIRTIO_IRQ_RING.ring as *const EventRing as *const u8;
        let res = ioos_cap::bind_irq(&capability, ring_ptr, VIRTIO_IRQ_RING.ring.len() as u32);

        match res {
            Ok(()) => {
                let ring_addr = &VIRTIO_IRQ_RING.ring as *const EventRing as usize;
                if attempt <= 4 {
                    crate::serial_println!(
                        "[VIRTIO] bind_irq_ring ok attempt={} ring_uva=0x{:x} len={}",
                        attempt,
                        ring_addr,
                        VIRTIO_IRQ_RING.ring.len()
                    );
                }
            }
            Err(_) => {
                if attempt <= 4 {
                    crate::serial_println!("[VIRTIO] bind_irq_ring failed attempt={}", attempt);
                }
                IRQ_BOUND.store(false, AtomicOrdering::Release);
            }
        }
    }
}

fn boot_info_caps() -> Option<&'static [Capability]> {
    let ptr = BOOT_INFO_PTR.load(AtomicOrdering::Acquire);
    if ptr == 0 {
        return None;
    }
    let boot_info = ptr as *const BootInfo;
    let boot_info = unsafe { BootInfo::from_ptr(boot_info.cast::<u8>()) }?;
    unsafe { Some(boot_info.cap_array()) }
}

fn find_irq_cap(line: u32) -> Option<Capability> {
    let caps = boot_info_caps()?;
    caps.iter().copied().find(|cap| {
        let res = ResId::new(cap.res_id);
        res.ty() == 0x1 && res.payload() == (line & 0xFF)
    })
}

fn with_runtime<R>(f: impl FnOnce(&mut VirtioRuntime) -> R) -> Option<R> {
    let mut guard = VIRTIO_STATE.lock();
    guard.as_mut().map(f)
}

pub fn poll_irq() {
    static POLL_LOG: AtomicU32 = AtomicU32::new(0);
    let poll_sample = POLL_LOG.fetch_add(1, AtomicOrdering::Relaxed) + 1;
    if poll_sample <= 4 {
        crate::serial_println!("[VIRTIO] poll_irq entry sample={}", poll_sample);
    }
    // Lazy bind: ensure we have a ring binding once an IRQ capability is available.
    // (Bring-up on aarch64 relies on this to observe virtio-mmio INTx.)
    bind_irq_ring();
    // 10ms 窓で最大 32 completion を処理。残があれば次ループで優先的に poll する。
    const COMPLETION_BUDGET: usize = 32;

    // リングを全部読む（ACK は後段で 1 回）
    let mut need_ack = false;
    let mut matched_irq: Option<u32> = None;
    while let Some(ev) = VIRTIO_IRQ_RING.ring.pop() {
        if ev.type_ != EVENT_TYPE_IRQ {
            continue;
        }
        let Some(expected_irq) = virtio_irq_line() else {
            continue;
        };
        let ev_line = ev.data32 & 0xFF;
        if ev_line != expected_irq {
            LAST_FAILED_IRQ_LINE.store(ev_line, AtomicOrdering::Release);
            let rebounded = LAST_REBOUND_IRQ_LINE.load(AtomicOrdering::Acquire);
            if ev_line != rebounded {
                if let Some(cap) = find_irq_cap(ev_line) {
                    register_irq_cap(cap);
                    LAST_REBOUND_IRQ_LINE.store(ev_line, AtomicOrdering::Release);
                }
            }
            continue;
        }
        LAST_FAILED_IRQ_LINE.store(INVALID_IRQ_LINE, AtomicOrdering::Release);
        need_ack = true;
        matched_irq = Some(expected_irq);
    }

    if need_ack && poll_sample <= 4 {
        if let Some(line) = matched_irq {
            crate::serial_println!("[VIRTIO] poll_irq irq_event line={}", line);
        }
    }

    // ACK を 1 回だけ実行（INTx レベルを下げる）
    if need_ack {
        let _ = with_runtime(|rt| rt.transport.ack_interrupt());
    }

    // completion を予算内でまとめて処理。残が出たらフラグを立てて次ループで即 poll。
    if need_ack {
        let _ = with_runtime(|runtime| {
            let mut processed = 0usize;
            while processed < COMPLETION_BUDGET {
                match poll_current_completion(runtime) {
                    Ok(true) => processed += 1,
                    Ok(false) => break,
                    Err(err) => return Err(err),
                }
            }
            // 残がありそうならソフトフラグを立てて次ループで強制 poll
            let pending = processed == COMPLETION_BUDGET;
            runtime.poll_pending = pending;
            VIRTIO_POLL_PENDING.store(pending, AtomicOrdering::Relaxed);
            Ok(processed)
        });
    } else {
        VIRTIO_POLL_PENDING.store(false, AtomicOrdering::Relaxed);
    }
}

fn virtio_irq_line() -> Option<u32> {
    let line = VIRTIO_IRQ_LINE.load(AtomicOrdering::Acquire);
    if line == INVALID_IRQ_LINE {
        None
    } else {
        Some(line)
    }
}

pub fn read_sector(sector: u64, out: &mut [u8]) -> VirtioBlkResult<usize> {
    if out.len() < VIRTIO_BLK_SECTOR_SIZE {
        return Err(VirtioBlkError::BufferTooSmall);
    }
    prepare_read(sector, out)?;
    wait_for_completion_blocking()?;
    Ok(VIRTIO_BLK_SECTOR_SIZE)
}

fn read_sector_bounded(
    sector: u64,
    out: &mut [u8],
    max_wait_ms: u64,
) -> VirtioBlkResult<Option<usize>> {
    if out.len() < VIRTIO_BLK_SECTOR_SIZE {
        return Err(VirtioBlkError::BufferTooSmall);
    }
    prepare_read(sector, out)?;
    let completed = wait_for_completion_bounded("selftest", max_wait_ms)?;
    if completed {
        Ok(Some(VIRTIO_BLK_SECTOR_SIZE))
    } else {
        Ok(None)
    }
}

fn prepare_read(sector: u64, out: &mut [u8]) -> VirtioBlkResult<()> {
    with_runtime(|runtime| prepare_read_locked(runtime, sector, out))
        .unwrap_or(Err(VirtioBlkError::NotInitialized))
}

fn prepare_read_locked(
    runtime: &mut VirtioRuntime,
    sector: u64,
    out: &mut [u8],
) -> VirtioBlkResult<()> {
    if runtime.queue.dma_cap.is_none() {
        return Err(VirtioBlkError::Transport(TransportError::Unsupported(
            "DMA capability unavailable",
        )));
    }
    let _ = poll_current_completion(runtime)?;
    runtime.state.scratch_offset = 0;

    let descriptors = runtime
        .descriptor_chain_alloc3()
        .ok_or(VirtioBlkError::QueueFull)?;

    let header_size = core::mem::size_of::<VirtioBlkReqHeader>();
    let (header_uva, header_phys) = runtime
        .alloc_scratch(header_size, 16)
        .ok_or(VirtioBlkError::ScratchExhausted)?;
    let (data_uva, data_phys) = runtime
        .alloc_scratch(VIRTIO_BLK_SECTOR_SIZE, VIRTIO_BLK_SECTOR_SIZE)
        .ok_or(VirtioBlkError::ScratchExhausted)?;
    let (status_uva, status_phys) = runtime
        .alloc_scratch(1, 1)
        .ok_or(VirtioBlkError::ScratchExhausted)?;

    unsafe {
        let header_ptr = header_uva as *mut VirtioBlkReqHeader;
        core::ptr::write_volatile(
            header_ptr,
            VirtioBlkReqHeader {
                typ: VIRTIO_BLK_T_IN,
                reserved: 0,
                sector,
            },
        );
        core::ptr::write_volatile(status_uva as *mut u8, 0xFF);
    }

    let head = descriptors[0];
    let data_desc = descriptors[1];
    let status_desc = descriptors[2];

    unsafe {
        let desc0 = runtime.desc_mut(head);
        (*desc0).addr = header_phys;
        (*desc0).len = header_size as u32;
        (*desc0).flags = VIRTQ_DESC_F_NEXT;
        (*desc0).next = data_desc;

        let desc1 = runtime.desc_mut(data_desc);
        (*desc1).addr = data_phys;
        (*desc1).len = VIRTIO_BLK_SECTOR_SIZE as u32;
        (*desc1).flags = VIRTQ_DESC_F_NEXT | VIRTQ_DESC_F_WRITE;
        (*desc1).next = status_desc;

        let desc2 = runtime.desc_mut(status_desc);
        (*desc2).addr = status_phys;
        (*desc2).len = 1;
        (*desc2).flags = VIRTQ_DESC_F_WRITE;
        (*desc2).next = 0;
    }

    runtime.current = Some(SimplePending {
        head,
        descriptors,
        data_uva,
        status_uva,
        dst_ptr: out.as_mut_ptr(),
        dst_len: out.len(),
    });

    if let Err(err) = runtime.push_avail(head) {
        runtime.descriptor_chain_free(&descriptors);
        runtime.current = None;
        return Err(err);
    }

    Ok(())
}

fn wait_for_completion_blocking() -> VirtioBlkResult<()> {
    let _ = wait_for_completion_inner("blocking", None)?;
    Ok(())
}

fn wait_for_completion_bounded(label: &'static str, max_wait_ms: u64) -> VirtioBlkResult<bool> {
    wait_for_completion_inner(label, Some(max_wait_ms))
}

fn wait_for_completion_inner(
    label: &'static str,
    max_wait_ms: Option<u64>,
) -> VirtioBlkResult<bool> {
    crate::serial_println!("[FS] storage_dev wait_blocking entry label={}", label);
    let start_ms = crate::orchestrator::monotonic_ms();
    let mut spins = 0u64;
    loop {
        let poll_result = with_runtime(poll_current_completion)
            .unwrap_or(Err(VirtioBlkError::NotInitialized))?;
        if poll_result {
            crate::serial_println!("[FS] storage_dev wait_blocking completion via poll");
            // Drain any queued IRQ events for bring-up visibility, even when completion was
            // detected by used-ring polling.
            poll_irq();
            return Ok(true);
        }
        poll_irq();
        if with_runtime(try_poll_without_irq).unwrap_or(false) {
            crate::serial_println!("[FS] storage_dev wait_blocking completion via used-ring",);
            return Ok(true);
        }
        spins = spins.wrapping_add(1);
        const EARLY_LOG_LIMIT: u64 = 16;
        if spins <= EARLY_LOG_LIMIT {
            crate::serial_println!("[FS] storage_dev wait_blocking pending spins={}", spins);
        }
        if let Some(limit_ms) = max_wait_ms {
            let now_ms = crate::orchestrator::monotonic_ms();
            if now_ms.saturating_sub(start_ms) >= limit_ms {
                crate::serial_println!(
                    "[FS] storage_dev wait_blocking timeout label={} spins={} elapsed_ms={}",
                    label,
                    spins,
                    now_ms.saturating_sub(start_ms)
                );
                return Ok(false);
            }
        }
        if spins.is_multiple_of(1_000_000) {
            // The ISR status register is read here as before; only its trace output is gone.
            with_runtime(|runtime| {
                let _ = runtime.transport.debug_read_isr_status();
            });
        }
        // busy spin を避け、kernel boundary を踏む（WaitSet はヒント）。
        kagiroi_rt::wait::wait(WaitSet::IPC_STOR | WaitSet::TIMER0);
    }
}

fn try_poll_without_irq(runtime: &mut VirtioRuntime) -> bool {
    // ソフトフラグが立っていれば優先的にまとめてドレイン
    if runtime.poll_pending {
        let mut drained = 0usize;
        while drained < 32 {
            match poll_current_completion(runtime) {
                Ok(true) => drained += 1,
                Ok(false) => break,
                Err(_) => break,
            }
        }
        if drained == 0 {
            runtime.poll_pending = false;
            VIRTIO_POLL_PENDING.store(false, AtomicOrdering::Relaxed);
        } else {
            VIRTIO_POLL_PENDING.store(true, AtomicOrdering::Relaxed);
            return true;
        }
    }
    // 1) check queue used index again (defensive against missed irq)
    let used_idx = unsafe { core::ptr::read_volatile(runtime.used_index_ptr()) };
    if runtime.state.last_used != used_idx {
        if let Ok(true) = poll_current_completion(runtime) {
            return true;
        }
    }
    // 2) check status byte of pending request for completion without irq
    if let Some(ref pending) = runtime.current {
        let status_byte = unsafe { core::ptr::read_volatile(pending.status_uva as *const u8) };
        if status_byte != 0xFF {
            let _ = poll_current_completion(runtime);
            return true;
        }
    }
    // 3) read ISR directly (in case no event ring entry generated)
    match runtime.transport.debug_read_isr_status() {
        Ok(status) => {
            if status != 0 {
                let _ = runtime.transport.ack_interrupt();
                if let Ok(true) = poll_current_completion(runtime) {
                    return true;
                }
            }
        }
        Err(_) => {}
    }
    false
}

/// poll_pending が立っているかを外部から確認する（WaitSet フェアネス補助用）
pub fn poll_pending() -> bool {
    VIRTIO_POLL_PENDING.load(AtomicOrdering::Relaxed)
}

fn poll_current_completion(runtime: &mut VirtioRuntime) -> VirtioBlkResult<bool> {
    if let Some(elem) = runtime.pop_used() {
        complete_current(runtime, elem)
    } else {
        Ok(false)
    }
}

fn complete_current(runtime: &mut VirtioRuntime, elem: VirtqUsedElem) -> VirtioBlkResult<bool> {
    let pending = match runtime.current.take() {
        Some(p) => p,
        None => return Ok(false),
    };

    if pending.head != elem.id as u16 {
        runtime.current = Some(pending);
        return Ok(false);
    }

    let status = unsafe { core::ptr::read_volatile(pending.status_uva as *const u8) };
    if status != VIRTIO_BLK_S_OK {
        runtime.descriptor_chain_free(&pending.descriptors);
        runtime.state.scratch_offset = 0;
        return Err(VirtioBlkError::DeviceError(status));
    }

    if pending.dst_len < VIRTIO_BLK_SECTOR_SIZE {
        runtime.descriptor_chain_free(&pending.descriptors);
        runtime.state.scratch_offset = 0;
        return Err(VirtioBlkError::BufferTooSmall);
    }

    unsafe {
        core::ptr::copy_nonoverlapping(
            pending.data_uva as *const u8,
            pending.dst_ptr,
            VIRTIO_BLK_SECTOR_SIZE,
        );
    }

    runtime.descriptor_chain_free(&pending.descriptors);
    runtime.state.scratch_offset = 0;

    Ok(true)
}
