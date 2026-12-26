#[cfg(target_arch = "x86_64")]
fn init_irq() {
    // Capability をまだ取得していない場合は毎回リトライする
    if !INIT.load(Ordering::Acquire) {
        let res = irq_line!(1);
        match cap::claim_for_process_lifetime(res, Rights::X | Rights::S) {
            Ok(cap) => {
                unsafe {
                    SAVED_CAP = Some(cap);
                }
                INIT.store(true, Ordering::Release);
                crate::serial_println!("[IRQ] claim irq1 capability success");
            }
            Err(err) => {
                static mut LOGGED: bool = false;
                unsafe {
                    if !LOGGED {
                        crate::serial_println!("[IRQ] claim irq1 capability failed err={:?}", err);
                        LOGGED = true;
                    }
                }
                return;
            }
        }
    }

    // PS/2 マウス IRQ12 も同じリングへバインド（RAW モード）
    if !MOUSE_INIT.load(Ordering::Acquire) {
        let res = irq_line!(IRQ_MOUSE as u8);
        match cap::claim_for_process_lifetime(res, Rights::X | Rights::S) {
            Ok(cap) => {
                unsafe {
                    MOUSE_CAP = Some(cap);
                }
                MOUSE_INIT.store(true, Ordering::Release);
                crate::serial_println!("[IRQ] claim irq12 capability success");
            }
            Err(err) => {
                static mut LOGGED: bool = false;
                unsafe {
                    if !LOGGED {
                        crate::serial_println!("[IRQ] claim irq12 capability failed err={:?}", err);
                        LOGGED = true;
                    }
                }
            }
        }
    }

    // 初期起動時に1回だけbindを試みる。失敗時は再試行できるよう BOUND を立てない。
    if !kbd_bound() {
        log_backlog_config_once();
        unsafe {
            if let Some(ref cap) = SAVED_CAP {
                #[cfg(target_arch = "x86_64")]
                {
                    let mut bound = false;
                    if irq_ring2_requested() {
                        IRQ_RING2_ACTIVE_KBD.store(false, Ordering::Release);
                        let ents = KBD_RING_LEN;
                        let mut addrs = [0u64; 3];
                        crate::serial_println!("[IRQ] bind2 irq1 request len={}", ents);
                        match crate::syscall::sys_exo_bind_irq2(
                            cap as *const _ as *const u8,
                            ents as usize,
                            addrs.as_mut_ptr(),
                        ) {
                            Ok(()) => {
                                KBD_RING2 = IrqRing2View {
                                    state_uva: addrs[0],
                                    buf_uva: addrs[1],
                                    doorbell_uva: addrs[2],
                                    state: addrs[0] as *const IrqRingState,
                                    buf: addrs[1] as *const ExoEvent,
                                    doorbell: addrs[2] as *mut IrqRingDoorbell,
                                };
                                KBD_RING2.store_read(0);
                                set_kbd_state(RingState::Bound);
                                IRQ_RING2_ACTIVE_KBD.store(true, Ordering::Release);
                                bound = true;
                                crate::serial_println!(
                                    "[IRQ] bind2 irq1 ok state=0x{:016x} buf=0x{:016x} doorbell=0x{:016x} len={}",
                                    addrs[0],
                                    addrs[1],
                                    addrs[2],
                                    ents
                                );
                            }
                            Err(err) => {
                                set_kbd_state(RingState::Unbound);
                                IRQ_RING2_ACTIVE_KBD.store(false, Ordering::Release);
                                static mut LOGGED: bool = false;
                                if !LOGGED {
                                    crate::serial_println!("[IRQ] bind2 irq1 failed err={:?}", err);
                                    LOGGED = true;
                                }
                            }
                        }
                    }
                    if !bound {
                        IRQ_RING2_ACTIVE_KBD.store(false, Ordering::Release);
                        let ents = kbd_ring().len() as u32;
                        crate::serial_println!(
                            "[IRQ] bind irq1 ring attempt ring=0x{:016x} len={}",
                            kbd_ring() as *const _ as usize,
                            ents
                        );
                        match cap::bind_irq(cap, kbd_ring() as *const _ as *const u8, ents) {
                            Ok(()) => {
                                let ring_uva = kbd_ring() as *const _ as usize;
                                crate::serial_println!(
                                    "[IRQ] bind irq1 ring success ring=0x{:016x} len={}",
                                    ring_uva,
                                    ents
                                );
                                set_kbd_state(RingState::Bound);
                                crate::serial_println!(
                                    "[FSDBG] keyboard bound=u8(1) ring_uva=0x{:016x} len={}",
                                    ring_uva,
                                    ents
                                );
                            }
                            Err(err) => {
                                set_kbd_state(RingState::Unbound);
                                static mut LOGGED: bool = false;
                                if !LOGGED {
                                    crate::serial_println!(
                                        "[IRQ] bind irq1 ring failed err={:?}",
                                        err
                                    );
                                    LOGGED = true;
                                }
                            }
                        }
                    }
                }
                #[cfg(not(target_arch = "x86_64"))]
                {
                    let ents = KBD_RING_LEN;
                    let mut addrs = [0u64; 3];
                    crate::serial_println!("[IRQ] bind2 irq1 request len={}", ents);
                    match crate::syscall::sys_exo_bind_irq2(
                        cap as *const _ as *const u8,
                        ents as usize,
                        addrs.as_mut_ptr(),
                    ) {
                        Ok(()) => {
                            KBD_RING2 = IrqRing2View {
                                state_uva: addrs[0],
                                buf_uva: addrs[1],
                                doorbell_uva: addrs[2],
                                state: addrs[0] as *const IrqRingState,
                                buf: addrs[1] as *const ExoEvent,
                                doorbell: addrs[2] as *mut IrqRingDoorbell,
                            };
                            KBD_RING2.store_read(0);
                            set_kbd_state(RingState::Bound);
                            crate::serial_println!(
                                "[IRQ] bind2 irq1 ok state=0x{:016x} buf=0x{:016x} doorbell=0x{:016x} len={}",
                                addrs[0],
                                addrs[1],
                                addrs[2],
                                ents
                            );
                        }
                        Err(err) => {
                            set_kbd_state(RingState::Unbound);
                            static mut LOGGED: bool = false;
                            if !LOGGED {
                                crate::serial_println!("[IRQ] bind2 irq1 failed err={:?}", err);
                                LOGGED = true;
                            }
                        }
                    }
                }
            }
        }
    }

    // マウス IRQ12 も同じリングへ bind（成功/失敗はログのみ、キーボードと独立再試行）
    if !mouse_bound() {
        unsafe {
            if let Some(ref cap) = MOUSE_CAP {
                #[cfg(target_arch = "x86_64")]
                {
                    let mut bound = false;
                    if irq_ring2_requested() {
                        IRQ_RING2_ACTIVE_MOUSE.store(false, Ordering::Release);
                        let ents = MOUSE_RING_LEN;
                        let mut addrs = [0u64; 3];
                        crate::serial_println!("[IRQ] bind2 irq12 request len={}", ents);
                        match crate::syscall::sys_exo_bind_irq2(
                            cap as *const _ as *const u8,
                            ents as usize,
                            addrs.as_mut_ptr(),
                        ) {
                            Ok(()) => {
                                MOUSE_RING2 = IrqRing2View {
                                    state_uva: addrs[0],
                                    buf_uva: addrs[1],
                                    doorbell_uva: addrs[2],
                                    state: addrs[0] as *const IrqRingState,
                                    buf: addrs[1] as *const ExoEvent,
                                    doorbell: addrs[2] as *mut IrqRingDoorbell,
                                };
                                MOUSE_RING2.store_read(0);
                                set_mouse_state(RingState::Bound);
                                IRQ_RING2_ACTIVE_MOUSE.store(true, Ordering::Release);
                                bound = true;
                                crate::serial_println!(
                                    "[IRQ] bind2 irq12 ok state=0x{:016x} buf=0x{:016x} doorbell=0x{:016x} len={}",
                                    addrs[0],
                                    addrs[1],
                                    addrs[2],
                                    ents
                                );
                            }
                            Err(err) => {
                                set_mouse_state(RingState::Unbound);
                                IRQ_RING2_ACTIVE_MOUSE.store(false, Ordering::Release);
                                static mut LOGGED: bool = false;
                                if !LOGGED {
                                    crate::serial_println!(
                                        "[IRQ] bind2 irq12 failed err={:?}",
                                        err
                                    );
                                    LOGGED = true;
                                }
                            }
                        }
                    }
                    if !bound {
                        IRQ_RING2_ACTIVE_MOUSE.store(false, Ordering::Release);
                        let ents = mouse_ring().len() as u32;
                        crate::serial_println!(
                            "[IRQ] bind irq12 ring attempt ring=0x{:016x} len={}",
                            mouse_ring() as *const _ as usize,
                            ents
                        );
                        match cap::bind_irq(cap, mouse_ring() as *const _ as *const u8, ents) {
                            Ok(()) => {
                                let ring_uva = mouse_ring() as *const _ as usize;
                                crate::serial_println!(
                                    "[IRQ] bind irq12 ring success ring=0x{:016x} len={}",
                                    ring_uva,
                                    ents
                                );
                                set_mouse_state(RingState::Bound);
                            }
                            Err(err) => {
                                set_mouse_state(RingState::Unbound);
                                static mut LOGGED: bool = false;
                                if !LOGGED {
                                    crate::serial_println!(
                                        "[IRQ] bind irq12 ring failed err={:?}",
                                        err
                                    );
                                    LOGGED = true;
                                }
                            }
                        }
                    }
                }
                #[cfg(not(target_arch = "x86_64"))]
                {
                    let ents = MOUSE_RING_LEN;
                    let mut addrs = [0u64; 3];
                    crate::serial_println!("[IRQ] bind2 irq12 request len={}", ents);
                    match crate::syscall::sys_exo_bind_irq2(
                        cap as *const _ as *const u8,
                        ents as usize,
                        addrs.as_mut_ptr(),
                    ) {
                        Ok(()) => {
                            MOUSE_RING2 = IrqRing2View {
                                state_uva: addrs[0],
                                buf_uva: addrs[1],
                                doorbell_uva: addrs[2],
                                state: addrs[0] as *const IrqRingState,
                                buf: addrs[1] as *const ExoEvent,
                                doorbell: addrs[2] as *mut IrqRingDoorbell,
                            };
                            MOUSE_RING2.store_read(0);
                            set_mouse_state(RingState::Bound);
                            crate::serial_println!(
                                "[IRQ] bind2 irq12 ok state=0x{:016x} buf=0x{:016x} doorbell=0x{:016x} len={}",
                                addrs[0],
                                addrs[1],
                                addrs[2],
                                ents
                            );
                        }
                        Err(err) => {
                            set_mouse_state(RingState::Unbound);
                            static mut LOGGED: bool = false;
                            if !LOGGED {
                                crate::serial_println!("[IRQ] bind2 irq12 failed err={:?}", err);
                                LOGGED = true;
                            }
                        }
                    }
                }
            }
        }
    }
}

#[cfg(not(target_arch = "x86_64"))]
fn init_irq() {
    // Every poll reaches this function, and reading the capability array
    // validates the whole BootInfo. The sealed BootInfo cannot gain a
    // capability later, so each lookup below runs once, found or not.
    static LOOKED_UP: AtomicBool = AtomicBool::new(false);
    if LOOKED_UP.load(Ordering::Acquire) {
        return;
    }
    let boot_info_ptr = unsafe { crate::runtime::tasks::display_state_ref().boot_info_ptr };
    let Some(boot_info) = (unsafe {
        libos_common::bootinfo::BootInfo::from_ptr(boot_info_ptr.cast::<u8>())
    }) else {
        static LOGGED: AtomicBool = AtomicBool::new(false);
        if !LOGGED.swap(true, Ordering::Relaxed) {
            crate::serial_println!("[IRQ] input caps missing (bootinfo null)");
        }
        return;
    };
    LOOKED_UP.store(true, Ordering::Release);

    let all_caps = unsafe { boot_info.cap_array() };
    let kbd_res = ResId::make(0x1, IRQ_KEYBOARD & 0xFF).0;
    let mouse_res = ResId::make(0x1, IRQ_MOUSE & 0xFF).0;

    if !INIT.load(Ordering::Acquire) {
        if let Some(cap) = all_caps.iter().find(|cap| cap.res_id == kbd_res) {
            unsafe {
                SAVED_CAP = Some(*cap);
            }
            INIT.store(true, Ordering::Release);
            crate::serial_println!("[IRQ] input cap loaded irq{}", IRQ_KEYBOARD);
        } else {
            static LOGGED: AtomicBool = AtomicBool::new(false);
            if !LOGGED.swap(true, Ordering::Relaxed) {
                crate::serial_println!("[IRQ] irq cap missing irq{}", IRQ_KEYBOARD);
            }
            return;
        }
    }

    if !MOUSE_INIT.load(Ordering::Acquire) {
        if let Some(cap) = all_caps.iter().find(|cap| cap.res_id == mouse_res) {
            unsafe {
                MOUSE_CAP = Some(*cap);
            }
            MOUSE_INIT.store(true, Ordering::Release);
            crate::serial_println!("[IRQ] input cap loaded irq{}", IRQ_MOUSE);
        } else {
            static LOGGED: AtomicBool = AtomicBool::new(false);
            if !LOGGED.swap(true, Ordering::Relaxed) {
                crate::serial_println!("[IRQ] irq cap missing irq{}", IRQ_MOUSE);
            }
        }
    }
}

#[cfg(not(target_arch = "x86_64"))]
pub fn rebind_irq() {
    unsafe {
        if SAVED_CAP.is_none() {
            static SKIP_LOG: AtomicBool = AtomicBool::new(false);
            if !SKIP_LOG.swap(true, Ordering::Relaxed) {
                crate::serial_println!("[FSDBG] keyboard rebind skipped (no saved cap)");
            }
            return;
        }
    }
    let prev = RING_STATE.swap(RingState::Binding);
    if matches!(prev, RingState::Binding) {
        crate::serial_println!("[FSDBG] keyboard rebind skipped (already running)");
        return;
    }
    // 0) 再バインド中は読み取り側を止める
    set_kbd_state(RingState::Unbound);
    set_mouse_state(RingState::Unbound);
    crate::serial_println!("[FSDBG] keyboard bound flag cleared for rebind");
    // 1) CAP再利用で bind2
    unsafe {
        match SAVED_CAP {
            Some(ref cap) => {
                let ents = KBD_RING_LEN;
                let mut addrs = [0u64; 3];
                crate::serial_println!("[REBIND] bind_irq2 len={}", ents);
                match crate::syscall::sys_exo_bind_irq2(
                    cap as *const _ as *const u8,
                    ents as usize,
                    addrs.as_mut_ptr(),
                ) {
                    Ok(()) => {
                        KBD_RING2 = IrqRing2View {
                            state_uva: addrs[0],
                            buf_uva: addrs[1],
                            doorbell_uva: addrs[2],
                            state: addrs[0] as *const IrqRingState,
                            buf: addrs[1] as *const ExoEvent,
                            doorbell: addrs[2] as *mut IrqRingDoorbell,
                        };
                        KBD_RING2.store_read(0);
                        crate::serial_println!(
                            "[FSDBG] keyboard bind2 ok state=0x{:016x} buf=0x{:016x} doorbell=0x{:016x} len={}",
                            addrs[0],
                            addrs[1],
                            addrs[2],
                            ents
                        );
                    }
                    Err(err) => {
                        crate::serial_println!("[FSDBG] keyboard bind2 err={:?}", err);
                        set_kbd_state(RingState::Unbound);
                        return;
                    }
                }
            }
            None => {
                crate::serial_println!("[FSDBG] keyboard rebind missing saved capability");
                set_kbd_state(RingState::Unbound);
                return;
            }
        }
    }

    // 1b) マウス IRQ12 も bind2 で再バインド（失敗してもキーボードは継続）
    unsafe {
        match MOUSE_CAP {
            Some(ref cap) => {
                let ents = MOUSE_RING_LEN;
                let mut addrs = [0u64; 3];
                crate::serial_println!("[REBIND] bind_irq2 mouse len={}", ents);
                match crate::syscall::sys_exo_bind_irq2(
                    cap as *const _ as *const u8,
                    ents as usize,
                    addrs.as_mut_ptr(),
                ) {
                    Ok(()) => {
                        MOUSE_RING2 = IrqRing2View {
                            state_uva: addrs[0],
                            buf_uva: addrs[1],
                            doorbell_uva: addrs[2],
                            state: addrs[0] as *const IrqRingState,
                            buf: addrs[1] as *const ExoEvent,
                            doorbell: addrs[2] as *mut IrqRingDoorbell,
                        };
                        MOUSE_RING2.store_read(0);
                        set_mouse_state(RingState::Bound);
                        crate::serial_println!(
                            "[FSDBG] mouse bind2 ok state=0x{:016x} buf=0x{:016x} doorbell=0x{:016x} len={}",
                            addrs[0],
                            addrs[1],
                            addrs[2],
                            ents
                        );
                    }
                    Err(err) => {
                        crate::serial_println!("[FSDBG] mouse bind2 err={:?}", err);
                        set_mouse_state(RingState::Unbound);
                    }
                }
            }
            None => {
                crate::serial_println!("[FSDBG] mouse rebind missing capability");
                set_mouse_state(RingState::Unbound);
            }
        }
    }

    // 2) 読み取り側アンロック
    set_kbd_state(RingState::Bound);
    crate::serial_println!("[FSDBG] keyboard bound flag set after rebind");
    log_ring_snapshot("rebind_complete");
}

#[cfg(target_arch = "x86_64")]
pub fn rebind_irq() {
    let prev = RING_STATE.swap(RingState::Binding);
    if matches!(prev, RingState::Binding) {
        crate::serial_println!("[FSDBG] keyboard rebind skipped (already running)");
        return;
    }
    drain_scancodes_for_rebind("rebind_pre");
    if irq_ring2_requested() {
        let mut ring2_bound = false;
        // 0) 再バインド中は読み取り側を止める
        set_kbd_state(RingState::Unbound);
        set_mouse_state(RingState::Unbound);
        crate::serial_println!("[FSDBG] keyboard bound flag cleared for rebind");
        IRQ_RING2_ACTIVE_KBD.store(false, Ordering::Release);
        IRQ_RING2_ACTIVE_MOUSE.store(false, Ordering::Release);
        // 1) CAP再利用で bind2
        unsafe {
            match SAVED_CAP {
                Some(ref cap) => {
                    let ents = KBD_RING_LEN;
                    let mut addrs = [0u64; 3];
                    crate::serial_println!("[REBIND] bind_irq2 len={}", ents);
                    match crate::syscall::sys_exo_bind_irq2(
                        cap as *const _ as *const u8,
                        ents as usize,
                        addrs.as_mut_ptr(),
                    ) {
                        Ok(()) => {
                            KBD_RING2 = IrqRing2View {
                                state_uva: addrs[0],
                                buf_uva: addrs[1],
                                doorbell_uva: addrs[2],
                                state: addrs[0] as *const IrqRingState,
                                buf: addrs[1] as *const ExoEvent,
                                doorbell: addrs[2] as *mut IrqRingDoorbell,
                            };
                            KBD_RING2.store_read(0);
                            IRQ_RING2_ACTIVE_KBD.store(true, Ordering::Release);
                            ring2_bound = true;
                            crate::serial_println!(
                                "[FSDBG] keyboard bind2 ok state=0x{:016x} buf=0x{:016x} doorbell=0x{:016x} len={}",
                                addrs[0],
                                addrs[1],
                                addrs[2],
                                ents
                            );
                        }
                        Err(err) => {
                            crate::serial_println!("[FSDBG] keyboard bind2 err={:?}", err);
                            set_kbd_state(RingState::Unbound);
                            IRQ_RING2_ACTIVE_KBD.store(false, Ordering::Release);
                        }
                    }
                }
                None => {
                    crate::serial_println!("[FSDBG] keyboard rebind missing saved capability");
                    set_kbd_state(RingState::Unbound);
                    IRQ_RING2_ACTIVE_KBD.store(false, Ordering::Release);
                }
            }
        }

        if ring2_bound {
            // 1b) マウス IRQ12 も bind2 で再バインド（失敗してもキーボードは継続）
            unsafe {
                match MOUSE_CAP {
                    Some(ref cap) => {
                        let ents = MOUSE_RING_LEN;
                        let mut addrs = [0u64; 3];
                        crate::serial_println!("[REBIND] bind_irq2 mouse len={}", ents);
                        match crate::syscall::sys_exo_bind_irq2(
                            cap as *const _ as *const u8,
                            ents as usize,
                            addrs.as_mut_ptr(),
                        ) {
                            Ok(()) => {
                                MOUSE_RING2 = IrqRing2View {
                                    state_uva: addrs[0],
                                    buf_uva: addrs[1],
                                    doorbell_uva: addrs[2],
                                    state: addrs[0] as *const IrqRingState,
                                    buf: addrs[1] as *const ExoEvent,
                                    doorbell: addrs[2] as *mut IrqRingDoorbell,
                                };
                                MOUSE_RING2.store_read(0);
                                set_mouse_state(RingState::Bound);
                                IRQ_RING2_ACTIVE_MOUSE.store(true, Ordering::Release);
                                crate::serial_println!(
                                    "[FSDBG] mouse bind2 ok state=0x{:016x} buf=0x{:016x} doorbell=0x{:016x} len={}",
                                    addrs[0],
                                    addrs[1],
                                    addrs[2],
                                    ents
                                );
                            }
                            Err(err) => {
                                crate::serial_println!("[FSDBG] mouse bind2 err={:?}", err);
                                set_mouse_state(RingState::Unbound);
                                IRQ_RING2_ACTIVE_MOUSE.store(false, Ordering::Release);
                            }
                        }
                    }
                    None => {
                        crate::serial_println!("[FSDBG] mouse rebind missing capability");
                        set_mouse_state(RingState::Unbound);
                        IRQ_RING2_ACTIVE_MOUSE.store(false, Ordering::Release);
                    }
                }
            }

            // 2) 読み取り側アンロック
            set_kbd_state(RingState::Bound);
            crate::serial_println!("[FSDBG] keyboard bound flag set after rebind");
            log_ring_snapshot("rebind_complete");
            return;
        }
    }
    // 0) 再バインド中は読み取り側を止める
    set_kbd_state(RingState::Unbound);
    crate::serial_println!("[FSDBG] keyboard bound flag cleared for rebind");
    // 1) リングの読み書きポインタを確実にリセット
    unsafe {
        kbd_ring().reset();
    }

    // 2) ログはシリアルにのみ出力（STDOUTを一切汚さない）
    let ring_uva = unsafe { kbd_ring() as *const _ as usize };
    let ring_len = kbd_ring().len() as u32;
    crate::serial_println!(
        "[REBIND] bind_irq addr={:#018x} len={:#08x}",
        ring_uva,
        ring_len
    );

    // 3) CAP再利用でbind → 強制rebind → IRQ1再有効化
    unsafe {
        match SAVED_CAP {
            Some(ref cap) => {
                crate::serial_println!(
                    "[FSDBG] keyboard cap::bind_irq enter ring_uva=0x{:016x} len={}",
                    ring_uva,
                    ring_len
                );
                match cap::bind_irq(cap, kbd_ring() as *const _ as *const u8, ring_len) {
                    Ok(()) => {
                        crate::serial_println!(
                            "[FSDBG] keyboard cap::bind_irq ok ring_uva=0x{:016x} len={}",
                            ring_uva,
                            ring_len
                        );
                    }
                    Err(err) => {
                        crate::serial_println!(
                            "[FSDBG] keyboard cap::bind_irq err={:?} ring_uva=0x{:016x}",
                            err,
                            ring_uva
                        );
                        set_kbd_state(RingState::Unbound);
                        return;
                    }
                }
            }
            None => {
                crate::serial_println!("[FSDBG] keyboard rebind missing saved capability");
                set_kbd_state(RingState::Unbound);
                return;
            }
        }
    }
    crate::serial_println!(
        "[FSDBG] keyboard force_rebind syscall enter ring_uva=0x{:016x}",
        ring_uva
    );
    let reb = crate::syscall::sys_exo_force_rebind_ring(ring_uva);
    crate::serial_println!(
        "[FSDBG] keyboard force_rebind ret=0x{:x} ring_uva=0x{:016x}",
        reb,
        ring_uva
    );
    if reb != 0 {
        crate::serial_println!("[FSDBG] keyboard force_rebind failed -> keep bound flag cleared");
        set_kbd_state(RingState::Unbound);
        return;
    }
    let reen = crate::syscall::sys_reenable_irq1();
    crate::serial_println!("[FSDBG] keyboard sys_reenable ret=0x{:x}", reen);
    if reen != 0 {
        crate::serial_println!("[FSDBG] keyboard sys_reenable failed -> keep bound flag cleared");
        set_kbd_state(RingState::Unbound);
        return;
    }

    // 4) 読み取り側アンロック
    set_kbd_state(RingState::Bound);
    crate::serial_println!("[FSDBG] keyboard bound flag set after rebind");
    log_ring_snapshot("rebind_complete");
}

pub fn get_char() -> Option<char> {
    // 起動とバインド済み確認
    init_irq();
    // virtio-input 経由の scancode を先に回収（IRQ未バインド環境の入力停止を回避）
    crate::drivers::virtio_input::pump();
    if let Some(sc) = {
        let mut pending = RECOVERED_SCANCODES.lock();
        pending.pop_front()
    } {
        return process_keyboard_char(sc);
    }
    if virtio_keyboard_present() && virtio_keyboard_recent() {
        return None;
    }
    if !kbd_bound() {
        return fallback_char();
    }
    // RINGから1個だけ取り出し
    if let Some(ev) = pop_kbd_event() {
        if ev.type_ != EVENT_TYPE_IRQ || ev.data32 != IRQ_KEYBOARD {
            return None;
        }
        let scancode = ev.data64 as u8;
        return process_keyboard_char(scancode);
    }
    None
}
