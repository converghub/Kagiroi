//! Signal upcall V1 (experimental, signal migration stages B2-1 to B2-3).
//!
//! The Kernel keeps a Linux thread's pending signals and mask, which
//! signals its thread group handles and which it ignores (the classes the
//! libOS names, [`OP_DISPOSITION_V1`]) and the interrupted registers of a
//! delivery. The libOS of the thread's address space keeps the actions
//! themselves (`rt_sigaction`) and each thread's alternate stack
//! (`sigaltstack`), builds the Linux signal frame, enters the handler and
//! restores the frame (`rt_sigreturn`). A thread whose SVC redirect
//! registration (`abi::svc_redirect`) names a libOS registers an upcall
//! entry inside that registration's passthrough range, the libOS text
//! (`OP_REGISTER_V1`).
//!
//! At a return to EL0 (a call's or an interrupt's) where a signal its group
//! handles is deliverable and the thread is outside the libOS text and the
//! registered guard range, the Kernel dequeues the signal, keeps the
//! interrupted registers in its own memory (it writes nothing into the
//! thread's memory there) and enters the entry with the stack pointer at
//! [`upcall_stack_v1`] of the interrupted one; no general register carries
//! anything. The libOS then fetches the record (`OP_FETCH_V1`), applies the
//! delivery's state change itself (the handler's mask with [`OP_MASK_V1`],
//! SA_RESETHAND with [`OP_DISPOSITION_V1`], SS_AUTODISARM in its own
//! record, see [`handler_mask_v1`] and [`frame_plan_v1`]),
//! writes the frame below [`FramePlanV1::top`] and resumes at the handler
//! with the redirect's return (`SVC_REDIRECT_OP_RETURN_V1`).
//!
//! A signal its group ignores is dropped and one whose default action ends
//! the process ends it; neither reaches the libOS. Every operation acts on
//! the calling thread (or its thread group's classes) only and conveys no
//! authority: the registration only selects where the caller's own
//! deliveries enter, the fetch only reads the delivery the Kernel started
//! for the caller, and the classes only select how the Kernel treats the
//! caller's own group's signals.
//!
//! An entry that opts in through `OP_REGISTER_SYNC_V1` also receives
//! synchronous application exceptions. A tagged record preserves the
//! trapped instruction's address/ESR or the seccomp result and syscall
//! number, with the same interrupted registers and fetch lifetime. A
//! filtered call the libOS itself issued (from its text or its call stub)
//! traps as the application's own call and is delivered the same way.

/// x1 = entry (inside the caller's SVC redirect passthrough range), x2 =
/// reserve, x3..x4 = guard range `[lo, hi)` (empty: 0, 0), x5 = 0. A later
/// registration replaces the earlier one; a new SVC redirect registration
/// drops it.
pub const OP_REGISTER_V1: u64 = 1;
/// x1 = [`RecordV1`] buffer, x2 = [`RECORD_BYTES_V1`], x3..x5 = 0. Returns
/// the signal number, `EINVAL` when the caller has no delivery to fetch.
pub const OP_FETCH_V1: u64 = 2;
/// Same arguments as OP_REGISTER_V1. The entry also accepts tagged
/// synchronous SIGSYS, SIGILL and SIGTRAP records. Older registrations
/// continue to receive the original asynchronous records only.
pub const OP_REGISTER_SYNC_V1: u64 = 3;
/// Also route precise EL0 data aborts on denied VMAs to the same
/// execution. This gives no access to the denied memory. The caller
/// must handle or reject every such abort, even without a signal action.
pub const OP_REGISTER_FAULT_V1: u64 = 11;
/// Install a temporary mask or poll the calling thread's suspension. Returns
/// 0 while waiting and 1 once a delivery is retained for the user return.
/// SIGSUSPEND_BEGIN_V1 takes x2 = mask address, x3 = mask size. POLL and
/// CANCEL take zeros in x2 and x3. The original mask survives every poll.
pub const OP_SIGSUSPEND_V1: u64 = 4;
pub const SIGSUSPEND_BEGIN_V1: u64 = 0;
pub const SIGSUSPEND_POLL_V1: u64 = 1;
pub const SIGSUSPEND_CANCEL_V1: u64 = 2;
/// x1 = signal set, x2 = [`TakenV1`] buffer, x3 = 0 or [`TAKE_INTERRUPT_V1`],
/// x4..x5 = 0 (rt_sigtimedwait and signalfd, the libOS's: stage B2-3). Take
/// the lowest pending member-directed number in the set, then, if there
/// is none, the lowest pending group-directed number. Ignore mask and
/// disposition, write its record and return its number. When none of
/// the set is pending: 0, or with `TAKE_INTERRUPT_V1` `EINTR` when a signal
/// outside the set is deliverable to the thread (selected for its next
/// application return, as a poll arming's `FLAG_SIGNAL_V1` selects one).
/// With x2 = 0 and x3 = [`TAKE_PEEK_V1`] report the same member-first
/// choice, or 0, without consuming it. SIGKILL and SIGSTOP are in no set.
/// A refused copy does not consume the record or undo a concurrent discard.
pub const OP_TAKE_V1: u64 = 5;
pub const TAKE_INTERRUPT_V1: u64 = 1 << 0;
pub const TAKE_PEEK_V1: u64 = 1 << 1;
/// x1 = signal (1..=64, never SIGKILL or SIGSTOP), x2 = its class
/// ([`DISPOSITION_DEFAULT_V1`], [`DISPOSITION_IGNORE_V1`] or
/// [`DISPOSITION_HANDLER_V1`]), x3..x5 = 0 (stage B2-2). Sets the class for
/// every thread of the caller's thread group, which shares its dispositions.
/// A signal the group now ignores ([`disposition_ignores_v1`]) is no longer
/// pending in it.
pub const OP_DISPOSITION_V1: u64 = 6;
/// x1 = buffer of two words, x2..x5 = 0: writes the caller's handled and
/// ignored signal sets (bit `n - 1` for signal `n`).
pub const OP_DISPOSITIONS_V1: u64 = 7;
/// x1 = mask, x2..x5 = 0: the calling thread's mask (never SIGKILL or
/// SIGSTOP). A signal it unblocks is delivered at the next application
/// return.
pub const OP_MASK_V1: u64 = 8;
// 9 was OP_ALTSTACK_V1 (the alternate-stack words the Kernel kept for the
// libOS): the libOS keeps each thread's alternate stack itself.
/// x1 = signal (1..=64), x2..x5 = 0: queue it on the calling thread. The
/// libOS hands back a signal whose disposition changed after the Kernel
/// took it (the Kernel then acts on the class it now has).
pub const OP_RAISE_V1: u64 = 10;

/// Replace one one-shot counter event of the caller's own execution group.
/// x1 = slot, x2 = deliverable channel, x3 = absolute CNTVCT_EL0 tick,
/// x4 = opaque nonzero cookie, x5 = flags. Zero x2..x5 cancels the slot.
/// COUNTER_KEEP_READY_V1 preserves one already eligible event across a
/// replacement or stop. Return 1 when the previous arm moved to the
/// ready slot, 2 if only a previously retained event remains, otherwise
/// 0. A full cancellation removes even a retained event. Simultaneously
/// eligible edges in the same slot and channel form one claim. Its newest
/// cookie identifies the last arm, the first arrival determines queue
/// position, and status holds the number of extra
/// edges as a saturating u32. Slots claim independently unless they
/// explicitly request [COUNTER_JOIN_EARLIER_V1].
/// No user pointers or other execution identities are accepted. Threads
/// share the slot. A new process, or a new image, starts with no slots.
/// Eligible at or after the tick, once, either through a take or a handler.
/// A counter event has info_tag 0 and code COUNTER_EVENT_V1. In both
/// TakenV1 and RecordV1, pid/uid hold low/high cookie words, not a sender.
pub const OP_COUNTER_EVENT_V1: u64 = 12;
// Slots are materialized on demand. Leave room for independent
// notification sources in addition to a full bank of software timers.
pub const COUNTER_SLOTS_V1: usize = 64;
pub const COUNTER_EVENT_V1: i32 = i32::MIN;
pub const COUNTER_KEEP_READY_V1: u64 = 2;
/// An ordinary group offer to a channel may share this already eligible
/// edge. Never folds an earlier offer, a peer slot or a thread-only offer.
pub const COUNTER_FOLD_OFFER_V1: u64 = 4;
/// A due edge can follow an earlier shared, timestamped event on the same
/// channel. Both retire only if the earlier event is successfully claimed.
/// Private offers never collect these edges. A replacement after selection
/// cannot join the claim, even if its timestamp is in the past.
pub const COUNTER_JOIN_EARLIER_V1: u64 = 8;
/// x1 = slot, x2 = cookie, x3..x5 = 0. Was this exact current or retained event
/// discarded on delivery? Never takes an event or reads a peer's bank.
pub const OP_COUNTER_DISCARDED_V1: u64 = 13;
/// x1 is a channel mask for independent queued deliveries; x2..x5 = 0.
/// Other channels coalesce separately at each address. Group events are
/// claimable by any member. Member events have priority over group events.
/// Independent channels may occupy at most CAPTURE_BURST_V1 entries per
/// destination, with a separate reservation for coalescing channels.
/// Request origin information on subsequent directly offered
/// events in the registered execution. Each child starts with empty pending
/// state and inherits the request. A replacement image must opt in again.
/// Credentials and group numbers use the receiver's view at offer time.
pub const OP_CAPTURE_ORIGIN_V1: u64 = 14;
/// x1 = slot, x2 = cookie, x3..x5 = 0. Was the exact current or retained
/// edge delivered as part of a different shared event? Non-consuming.
pub const OP_COUNTER_JOINED_V1: u64 = 15;
/// Same arguments as [OP_CAPTURE_ORIGIN_V1]. Where both images register
/// V2 and the same mask, retain pending direct records over a single
/// owner's image replacement. Before registration only ordinary pending
/// bits are visible. A taken or discarded bit cannot recover its origin.
/// This never transfers counters, a peer's mailbox, or an in-flight claim.
pub const OP_CAPTURE_ORIGIN_V2: u64 = 16;
pub const CAPTURE_BURST_V1: usize = 64;
/// The sender addressed an individual member, not its execution group.
/// The libOS owns the translation to the application's signal cause.
pub const MEMBER_OFFER_V1: i32 = i32::MIN + 1;

pub const fn counter_event_valid_v1(
    slot: u64,
    channel: u64,
    tick: u64,
    cookie: u64,
    flags: u64,
) -> bool {
    slot < COUNTER_SLOTS_V1 as u64
        && flags & !(COUNTER_KEEP_READY_V1 | COUNTER_FOLD_OFFER_V1 | COUNTER_JOIN_EARLIER_V1) == 0
        && (channel != 0 || flags & (COUNTER_FOLD_OFFER_V1 | COUNTER_JOIN_EARLIER_V1) == 0)
        && ((channel == 0 && tick == 0 && cookie == 0)
            || (channel > 0
                && channel <= 64
                && channel != SIGKILL as u64
                && channel != SIGSTOP as u64
                && tick != 0
                && cookie != 0))
}
pub const DISPOSITION_DEFAULT_V1: u64 = 0;
pub const DISPOSITION_IGNORE_V1: u64 = 1;
pub const DISPOSITION_HANDLER_V1: u64 = 2;

/// The class of a `sa_handler` value: `SIG_DFL` (0), `SIG_IGN` (1) or a
/// handler.
pub const fn disposition_class_v1(handler: u64) -> u64 {
    match handler {
        0 => DISPOSITION_DEFAULT_V1,
        1 => DISPOSITION_IGNORE_V1,
        _ => DISPOSITION_HANDLER_V1,
    }
}

/// A caller can query the fixed dispositions but cannot change them.
/// Check the full register before the libOS narrows it to a signal number.
pub const fn disposition_request_v1(sig: u64, change: bool) -> bool {
    sig >= 1 && sig <= 64 && (!change || SIGNAL_MASK_V1 & (1u64 << (sig - 1)) != 0)
}

pub const fn disposition_valid_v1(sig: u64, class: u64) -> bool {
    disposition_request_v1(sig, true) && class <= DISPOSITION_HANDLER_V1
}

/// Whether `sig` with `class` is ignored: `SIG_IGN`, or the default action
/// of a signal Linux ignores by default.
pub const fn disposition_ignores_v1(sig: u32, class: u64) -> bool {
    class == DISPOSITION_IGNORE_V1
        || (class == DISPOSITION_DEFAULT_V1
            && matches!(linux_default_v1(sig), Some(DefaultActionV1::Ignore)))
}

/// The action selected by a signal and its validated disposition class.
/// An explicit ignore survives exec. A default ignore only discards the
/// pending event. An unsupported stop is neither a discard nor a fatality.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DispositionV1 {
    pub handled: bool,
    pub ignored: bool,
    pub discard: bool,
    pub terminates: bool,
}

pub fn disposition_v1(signal: u32, class: u64) -> DispositionV1 {
    DispositionV1 {
        handled: class == DISPOSITION_HANDLER_V1,
        ignored: class == DISPOSITION_IGNORE_V1,
        discard: disposition_ignores_v1(signal, class),
        terminates: class == DISPOSITION_DEFAULT_V1
            && linux_default_v1(signal).is_some_and(|action| action.terminates()),
    }
}

/// The shape of a take (x2, x3), before the thread's state is looked at.
pub const fn take_valid_v1(out: u64, flags: u64) -> bool {
    match flags {
        0 | TAKE_INTERRUPT_V1 => out != 0,
        TAKE_PEEK_V1 => out == 0,
        _ => false,
    }
}

/// What [`OP_TAKE_V1`] writes: the signal, and a SIGCHLD's child record
/// (code and status are the kind and full status from child_exit::RecordV1,
/// plus the visible PID and UID). A counter event carries its opaque cookie
/// as described by [OP_COUNTER_EVENT_V1]. With [OP_CAPTURE_ORIGIN_V1],
/// sender records have the visible group number in pid, real uid and code
/// [SI_USER] or [MEMBER_OFFER_V1]. Without it ordinary events have
/// [SI_USER] and zeros.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TakenV1 {
    pub signo: u32,
    pub code: i32,
    pub pid: u32,
    pub uid: u32,
    pub status: i32,
    pub reserved: u32,
}

pub const TAKEN_BYTES_V1: usize = core::mem::size_of::<TakenV1>();
const _: () = assert!(TAKEN_BYTES_V1 == 24);

impl TakenV1 {
    pub fn to_bytes(&self) -> [u8; TAKEN_BYTES_V1] {
        let mut out = [0u8; TAKEN_BYTES_V1];
        for (i, word) in [
            self.signo,
            self.code as u32,
            self.pid,
            self.uid,
            self.status as u32,
            self.reserved,
        ]
        .into_iter()
        .enumerate()
        {
            out[i * 4..i * 4 + 4].copy_from_slice(&word.to_le_bytes());
        }
        out
    }
}

/// Bytes kept between the interrupted stack pointer and the entry's: the
/// frame (and its frame record) goes there when it stays on this stack.
pub const RESERVE_MIN_V1: u64 = 8192;
pub const RESERVE_MAX_V1: u64 = 1 << 16;
/// Longest guard range (the libOS's call stub outside its text).
pub const GUARD_MAX_V1: u64 = 1 << 16;

/// Linux `struct rt_sigframe` (siginfo and ucontext with the base and
/// FPSIMD contexts); a 16-byte frame record (x29, x30) follows it.
pub const LINUX_FRAME_BYTES_V1: u64 = 4688;
pub const LINUX_FRAME_RECORD_BYTES_V1: u64 = 16;
/// Offset of `uc` (the ucontext) in the frame.
pub const LINUX_FRAME_UCONTEXT_V1: u64 = 128;

pub const SA_SIGINFO: u64 = 0x0000_0004;
pub const SA_RESTORER: u64 = 0x0400_0000;
pub const SA_ONSTACK: u64 = 0x0800_0000;
pub const SA_RESTART: u64 = 0x1000_0000;
pub const SA_NODEFER: u64 = 0x4000_0000;
pub const SA_RESETHAND: u64 = 0x8000_0000;
pub const SS_ONSTACK: u32 = 1;
pub const SS_DISABLE: u32 = 2;
pub const SS_AUTODISARM: u32 = 1 << 31;
pub const SIGKILL: u32 = 9;
pub const SIGSEGV: u32 = 11;
pub const SIGCHLD: u32 = 17;
pub const SIGSTOP: u32 = 19;
/// Bits a signal mask can hold: never SIGKILL or SIGSTOP.
pub const SIGNAL_MASK_V1: u64 = !((1 << (SIGKILL - 1)) | (1 << (SIGSTOP - 1)));
/// `si_code` of a signal another process or thread sent.
pub const SI_USER: i32 = 0;
pub const SYS_SECCOMP: i32 = 1;
/// Audit architecture in the Linux AArch64 seccomp data and SIGSYS info.
pub const AUDIT_ARCH_AARCH64: u32 = 0xc000_00b7;
pub const SIGSYS: u32 = 31;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u32)]
pub enum InstructionSignalV1 {
    Illegal = 4,
    Breakpoint = 5,
    DataAbort = 11,
}

impl InstructionSignalV1 {
    /// The same diagnostic label accompanies delivery and termination.
    pub const fn diagnostic_name(self) -> &'static str {
        match self {
            Self::Illegal => "SIGILL",
            Self::Breakpoint => "SIGTRAP",
            Self::DataAbort => "SIGSEGV",
        }
    }
}

/// The exception facts sent by the Kernel for one synchronous delivery.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SyncCauseV1 {
    Instruction {
        signal: InstructionSignalV1,
        address: u64,
        esr: u64,
    },
    Seccomp {
        nr: u32,
        data: u16,
    },
}

impl SyncCauseV1 {
    pub const fn signo(self) -> u32 {
        match self {
            Self::Instruction { signal, .. } => signal as u32,
            Self::Seccomp { .. } => SIGSYS,
        }
    }
}

/// What [`OP_FETCH_V1`] writes: the interrupted registers, the signal and
/// its information, the mask the handler's return restores (`mask`) and the
/// mask in force when the Kernel took the signal (`active_mask`, a
/// sigsuspend's or a wait's own). The action and the alternate stack are
/// the libOS's: `reserved` and the `ss_*` words are zero from the Kernel
/// (the libOS fills the `ss_*` words of its own copy before it writes the
/// frame).
/// Asynchronous records have info_tag zero, with pid, uid and status in
/// that order. A child record uses the same raw kind and status as TakenV1.
/// For a synchronous record the same four words hold the
/// tagged cause. This preserves the record size and the original
/// asynchronous representation.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RecordV1 {
    pub x: [u64; 31],
    pub sp: u64,
    pub pc: u64,
    pub pstate: u64,
    pub signo: u32,
    pub code: i32,
    pub pid: u32,
    pub uid: u32,
    pub status: i32,
    pub info_extra: u32,
    pub mask: u64,
    pub reserved: [u64; 3],
    pub active_mask: u64,
    pub ss_sp: u64,
    pub ss_size: u64,
    pub ss_flags: u32,
    pub info_tag: u32,
}

pub const RECORD_BYTES_V1: usize = core::mem::size_of::<RecordV1>();

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct InvalidSignalInfoV1;

impl RecordV1 {
    const INSTRUCTION: u32 = 1;
    const SECCOMP: u32 = 2;

    pub fn set_synchronous(&mut self, cause: SyncCauseV1) {
        self.signo = cause.signo();
        self.code = 1;
        match cause {
            SyncCauseV1::Instruction { address, esr, .. } => {
                self.info_tag = Self::INSTRUCTION;
                self.pid = address as u32;
                self.uid = (address >> 32) as u32;
                self.status = esr as i32;
                self.info_extra = (esr >> 32) as u32;
            }
            SyncCauseV1::Seccomp { nr, data } => {
                self.info_tag = Self::SECCOMP;
                self.code = SYS_SECCOMP;
                self.pid = nr;
                self.uid = u32::from(data);
                self.status = 0;
                self.info_extra = 0;
            }
        }
    }

    /// An unknown tag or an inconsistent signal number is an invalid
    /// record. A zero tag keeps the sender/child representation of B2-1.
    pub fn synchronous(&self) -> Result<Option<SyncCauseV1>, InvalidSignalInfoV1> {
        let cause = match (self.info_tag, self.signo) {
            (0, _) => return Ok(None),
            (Self::INSTRUCTION, 4 | 5 | 11) => SyncCauseV1::Instruction {
                signal: if self.signo == 4 {
                    InstructionSignalV1::Illegal
                } else if self.signo == 5 {
                    InstructionSignalV1::Breakpoint
                } else {
                    InstructionSignalV1::DataAbort
                },
                address: u64::from(self.pid) | (u64::from(self.uid) << 32),
                esr: u64::from(self.status as u32) | (u64::from(self.info_extra) << 32),
            },
            (Self::SECCOMP, SIGSYS) => SyncCauseV1::Seccomp {
                nr: self.pid,
                data: self.uid.try_into().map_err(|_| InvalidSignalInfoV1)?,
            },
            _ => return Err(InvalidSignalInfoV1),
        };
        Ok(Some(cause))
    }

    pub fn to_bytes(&self) -> [u8; RECORD_BYTES_V1] {
        let mut out = [0u8; RECORD_BYTES_V1];
        let mut at = 0;
        let mut put = |bytes: &[u8]| {
            out[at..at + bytes.len()].copy_from_slice(bytes);
            at += bytes.len();
        };
        for word in self.x {
            put(&word.to_le_bytes());
        }
        for word in [self.sp, self.pc, self.pstate] {
            put(&word.to_le_bytes());
        }
        put(&self.signo.to_le_bytes());
        put(&self.code.to_le_bytes());
        put(&self.pid.to_le_bytes());
        put(&self.uid.to_le_bytes());
        put(&self.status.to_le_bytes());
        put(&self.info_extra.to_le_bytes());
        for word in [
            self.mask,
            self.reserved[0],
            self.reserved[1],
            self.reserved[2],
            self.active_mask,
            self.ss_sp,
            self.ss_size,
        ] {
            put(&word.to_le_bytes());
        }
        put(&self.ss_flags.to_le_bytes());
        put(&self.info_tag.to_le_bytes());
        out
    }
}

/// Linux's default action of a signal.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DefaultActionV1 {
    Terminate,
    /// Terminate with a core dump (this personality writes none).
    Core,
    Ignore,
    /// Stop (not supported: such a signal is ignored).
    Stop,
}

impl DefaultActionV1 {
    pub const fn terminates(self) -> bool {
        matches!(self, Self::Terminate | Self::Core)
    }
}

/// The default action Linux takes for `sig` (1..=64), `None` otherwise.
pub const fn linux_default_v1(sig: u32) -> Option<DefaultActionV1> {
    use DefaultActionV1::*;
    Some(match sig {
        3 | 4 | 5 | 6 | 7 | 8 | 11 | 24 | 25 | 31 => Core,
        17 | 18 | 23 | 28 => Ignore,
        SIGSTOP..=22 => Stop,
        1..=64 => Terminate,
        _ => return None,
    })
}

/// The mask a handler runs with: the mask before the delivery, the action's
/// mask and, without SA_NODEFER, the signal itself.
pub const fn handler_mask_v1(old: u64, action_mask: u64, flags: u64, sig: u32) -> u64 {
    let own = if flags & SA_NODEFER == 0 && sig >= 1 && sig <= 64 {
        1u64 << (sig - 1)
    } else {
        0
    };
    (old | action_mask | own) & SIGNAL_MASK_V1
}

/// Where a delivery's frame goes (Linux AArch64 `get_sigframe`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FramePlanV1 {
    /// The frame record ends here; the frame is right below it.
    pub top: u64,
    /// The interrupted stack pointer is on the alternate stack.
    pub on_alt: bool,
    /// The delivery moves to the alternate stack (SA_ONSTACK).
    pub switch: bool,
    /// The alternate stack after the delivery is disabled (SS_AUTODISARM).
    pub disarm: bool,
    /// `uc_stack.ss_flags` of the frame.
    pub uc_flags: u32,
}

pub const fn frame_plan_v1(
    sp: u64,
    ss_sp: u64,
    ss_size: u64,
    ss_flags: u32,
    action_flags: u64,
) -> FramePlanV1 {
    let enabled = ss_flags & SS_DISABLE == 0 && ss_sp != 0 && ss_size != 0;
    let end = ss_sp.checked_add(ss_size);
    let on_alt = enabled
        && match end {
            Some(end) => sp >= ss_sp && sp < end,
            None => false,
        };
    let switch = enabled && !on_alt && action_flags & SA_ONSTACK != 0 && end.is_some();
    let top = if switch {
        match end {
            Some(end) => end,
            None => sp,
        }
    } else {
        sp
    };
    FramePlanV1 {
        top,
        on_alt,
        switch,
        disarm: switch && ss_flags & SS_AUTODISARM != 0,
        uc_flags: if !enabled {
            SS_DISABLE
        } else {
            ss_flags | on_alt as u32
        },
    }
}

/// The frame's address for a plan, `None` when it does not fit (below the
/// first page or below the alternate stack it is on).
pub const fn frame_base_v1(plan: &FramePlanV1, ss_sp: u64) -> Option<u64> {
    let Some(record) = plan.top.checked_sub(LINUX_FRAME_RECORD_BYTES_V1) else {
        return None;
    };
    let Some(base) = (record & !15).checked_sub(LINUX_FRAME_BYTES_V1) else {
        return None;
    };
    if base < 4096 || ((plan.switch || plan.on_alt) && base < ss_sp) {
        None
    } else {
        Some(base)
    }
}

/// The entry's stack pointer: `reserve` below the interrupted one, aligned.
pub const fn upcall_stack_v1(sp: u64, reserve: u64) -> Option<u64> {
    match sp.checked_sub(reserve) {
        Some(at) if at & !15 >= 4096 => Some(at & !15),
        _ => None,
    }
}

/// A registration: the entry lies in the libOS text `[text_lo, text_hi)`,
/// the reserve holds a frame and the guard range is bounded.
pub const fn registration_valid_v1(
    entry: u64,
    reserve: u64,
    guard_lo: u64,
    guard_hi: u64,
    text_lo: u64,
    text_hi: u64,
) -> bool {
    entry >= text_lo
        && entry < text_hi
        && entry & 3 == 0
        && reserve >= RESERVE_MIN_V1
        && reserve <= RESERVE_MAX_V1
        && reserve & 15 == 0
        && guard_lo <= guard_hi
        && guard_hi - guard_lo <= GUARD_MAX_V1
}

/// No upcall interrupts the libOS: not inside its text or the guard range.
pub const fn upcall_excluded_v1(
    pc: u64,
    text_lo: u64,
    text_hi: u64,
    guard_lo: u64,
    guard_hi: u64,
) -> bool {
    (pc >= text_lo && pc < text_hi) || (pc >= guard_lo && pc < guard_hi)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn delivery_and_the_pending_set_agree_for_each_disposition() {
        for signal in 1..=64 {
            for class in [
                DISPOSITION_DEFAULT_V1,
                DISPOSITION_HANDLER_V1,
                DISPOSITION_IGNORE_V1,
            ] {
                let action = disposition_v1(signal, class);
                assert_eq!(action.handled, class == DISPOSITION_HANDLER_V1);
                assert_eq!(action.ignored, class == DISPOSITION_IGNORE_V1);
                assert_eq!(
                    action.discard,
                    action.ignored
                        || (class == DISPOSITION_DEFAULT_V1 && matches!(signal, 17 | 18 | 23 | 28))
                );
                assert_eq!(
                    action.terminates,
                    class == DISPOSITION_DEFAULT_V1 && !matches!(signal, 17..=23 | 28)
                );
                assert!(!(action.discard && action.terminates));
            }
        }
    }

    #[test]
    fn a_handler_blocks_its_own_signal_unless_nodefer_and_never_kill_or_stop() {
        assert_eq!(handler_mask_v1(0, 0, 0, 10), 1 << 9);
        assert_eq!(handler_mask_v1(1, 1 << 4, 0, 10), 1 | (1 << 4) | (1 << 9));
        assert_eq!(handler_mask_v1(0, 0, SA_NODEFER, 10), 0);
        assert_eq!(handler_mask_v1(0, u64::MAX, 0, 15), SIGNAL_MASK_V1);
        assert_eq!(handler_mask_v1(0, 0, 0, 0), 0);
        assert_eq!(handler_mask_v1(0, 0, 0, 65), 0);
    }

    #[test]
    fn the_frame_moves_to_the_alternate_stack_only_with_sa_onstack_from_outside_it() {
        let (alt, size) = (0x10_0000, 0x4000);
        let off = frame_plan_v1(0x20_0000, alt, size, 0, 0);
        assert_eq!(
            (off.top, off.on_alt, off.switch, off.disarm, off.uc_flags),
            (0x20_0000, false, false, false, 0)
        );
        let on = frame_plan_v1(0x20_0000, alt, size, SS_AUTODISARM, SA_ONSTACK);
        assert_eq!(
            (on.top, on.switch, on.disarm, on.uc_flags),
            (alt + size, true, true, SS_AUTODISARM)
        );
        // Already on it: stay, report SS_ONSTACK.
        let inside = frame_plan_v1(alt + 0x3000, alt, size, 0, SA_ONSTACK);
        assert_eq!(
            (inside.top, inside.on_alt, inside.switch, inside.uc_flags),
            (alt + 0x3000, true, false, SS_ONSTACK)
        );
        // Disabled or empty: never.
        let disabled = frame_plan_v1(0x20_0000, alt, size, SS_DISABLE, SA_ONSTACK);
        assert_eq!(
            (disabled.top, disabled.switch, disabled.uc_flags),
            (0x20_0000, false, SS_DISABLE)
        );
        let empty = frame_plan_v1(0x20_0000, 0, 0, 0, SA_ONSTACK);
        assert_eq!((empty.switch, empty.uc_flags), (false, SS_DISABLE));
        // An overflowing range is never used.
        let wrap = frame_plan_v1(0x20_0000, u64::MAX - 8, 0x100, 0, SA_ONSTACK);
        assert!(!wrap.switch && !wrap.on_alt);
    }

    #[test]
    fn the_frame_fits_below_its_top_or_is_refused() {
        let plan = frame_plan_v1(0x20_0008, 0, 0, 0, 0);
        let base = frame_base_v1(&plan, 0).unwrap();
        assert_eq!(base % 16, 0);
        assert!(base + LINUX_FRAME_BYTES_V1 + LINUX_FRAME_RECORD_BYTES_V1 <= 0x20_0008);
        assert_eq!(frame_base_v1(&frame_plan_v1(0x1800, 0, 0, 0, 0), 0), None);
        // An alternate stack too small for the frame.
        let small = frame_plan_v1(0x20_0000, 0x10_0000, 0x800, 0, SA_ONSTACK);
        assert!(small.switch);
        assert_eq!(frame_base_v1(&small, 0x10_0000), None);
    }

    #[test]
    fn the_entry_stack_is_below_the_reserve_and_the_registration_is_bounded() {
        assert_eq!(upcall_stack_v1(0x20_0008, 8192), Some(0x1F_E000));
        assert_eq!(upcall_stack_v1(0x2000, 8192), None);
        let (lo, hi) = (0x3_31F0_0000, 0x3_31F4_0000);
        assert!(registration_valid_v1(lo + 0x100, 8192, 0, 0, lo, hi));
        assert!(registration_valid_v1(
            lo + 0x100,
            8192,
            0x5000,
            0x500c,
            lo,
            hi
        ));
        assert!(!registration_valid_v1(hi, 8192, 0, 0, lo, hi));
        assert!(!registration_valid_v1(lo - 4, 8192, 0, 0, lo, hi));
        assert!(!registration_valid_v1(lo + 2, 8192, 0, 0, lo, hi));
        assert!(!registration_valid_v1(lo, 4096, 0, 0, lo, hi));
        assert!(!registration_valid_v1(
            lo,
            RESERVE_MAX_V1 + 16,
            0,
            0,
            lo,
            hi
        ));
        assert!(!registration_valid_v1(lo, 8200, 0, 0, lo, hi));
        assert!(!registration_valid_v1(lo, 8192, 2, 1, lo, hi));
        assert!(!registration_valid_v1(
            lo,
            8192,
            0,
            GUARD_MAX_V1 + 1,
            lo,
            hi
        ));
        assert!(upcall_excluded_v1(lo, lo, hi, 0x5000, 0x500c));
        assert!(upcall_excluded_v1(0x5008, lo, hi, 0x5000, 0x500c));
        assert!(!upcall_excluded_v1(hi, lo, hi, 0x5000, 0x500c));
        assert!(!upcall_excluded_v1(0x500c, lo, hi, 0x5000, 0x500c));
        assert!(!upcall_excluded_v1(0x1000, lo, hi, 0, 0));
    }

    #[test]
    fn tagged_causes_round_trip_without_widening_the_signal_wire() {
        let mut record = RecordV1::default();
        assert_eq!(record.synchronous(), Ok(None));
        for signal in [
            InstructionSignalV1::Illegal,
            InstructionSignalV1::Breakpoint,
            InstructionSignalV1::DataAbort,
        ] {
            let cause = SyncCauseV1::Instruction {
                signal,
                address: 0x0000_1122_3344_5566,
                esr: 0xfedc_ba98_8765_4321,
            };
            record.set_synchronous(cause);
            assert_eq!(record.signo, signal as u32);
            assert_eq!(record.synchronous(), Ok(Some(cause)));
            assert_eq!(record.to_bytes().len(), 360);
        }
        let cause = SyncCauseV1::Seccomp {
            nr: 198,
            data: 0xff12,
        };
        record.set_synchronous(cause);
        assert_eq!(record.signo, SIGSYS);
        assert_eq!(record.code, SYS_SECCOMP);
        assert_eq!(record.synchronous(), Ok(Some(cause)));
        record.uid = u32::MAX;
        assert_eq!(record.synchronous(), Err(InvalidSignalInfoV1));
        record.info_tag = 9;
        assert_eq!(record.synchronous(), Err(InvalidSignalInfoV1));
    }

    #[test]
    fn a_take_names_its_buffer_unless_it_only_peeks() {
        assert!(take_valid_v1(0x1000, 0));
        assert!(take_valid_v1(0x1000, TAKE_INTERRUPT_V1));
        assert!(take_valid_v1(0, TAKE_PEEK_V1));
        assert!(!take_valid_v1(0, 0));
        assert!(!take_valid_v1(0, TAKE_INTERRUPT_V1));
        assert!(!take_valid_v1(0x1000, TAKE_PEEK_V1));
        assert!(!take_valid_v1(0, TAKE_PEEK_V1 | TAKE_INTERRUPT_V1));
        assert!(!take_valid_v1(0x1000, 1 << 5));
        let taken = TakenV1 {
            signo: 17,
            code: 1,
            pid: 0x0102_0304,
            uid: 1000,
            status: -1,
            reserved: 0,
        };
        // SAFETY: a plain repr(C) struct of integers.
        let raw: [u8; TAKEN_BYTES_V1] = unsafe { core::mem::transmute(taken) };
        assert_eq!(taken.to_bytes(), raw);
    }

    #[test]
    fn the_libos_names_classes_and_never_those_of_kill_or_stop() {
        assert_eq!(disposition_class_v1(0), DISPOSITION_DEFAULT_V1);
        assert_eq!(disposition_class_v1(1), DISPOSITION_IGNORE_V1);
        assert_eq!(disposition_class_v1(0x40_1000), DISPOSITION_HANDLER_V1);
        for sig in (0..=65).chain([u64::MAX, 0x1_0000_0001]) {
            let query = (1..=64).contains(&sig);
            assert_eq!(disposition_request_v1(sig, false), query);
            assert_eq!(
                disposition_request_v1(sig, true),
                query && sig != 9 && sig != 19
            );
        }
        assert!(disposition_valid_v1(1, DISPOSITION_HANDLER_V1));
        assert!(disposition_valid_v1(64, DISPOSITION_IGNORE_V1));
        for sig in [0, 9, 19, 65] {
            assert!(!disposition_valid_v1(sig, DISPOSITION_DEFAULT_V1), "{sig}");
        }
        assert!(!disposition_valid_v1(10, 3));
        // SIG_IGN ignores, SIG_DFL ignores only Linux's default-ignored
        // signals (SIGCHLD, SIGCONT, SIGURG, SIGWINCH), a handler never.
        assert!(disposition_ignores_v1(10, DISPOSITION_IGNORE_V1));
        for sig in [17, 18, 23, 28] {
            assert!(disposition_ignores_v1(sig, DISPOSITION_DEFAULT_V1), "{sig}");
            assert!(
                !disposition_ignores_v1(sig, DISPOSITION_HANDLER_V1),
                "{sig}"
            );
        }
        for sig in [2, 10, 15, 19, 20, 31] {
            assert!(
                !disposition_ignores_v1(sig, DISPOSITION_DEFAULT_V1),
                "{sig}"
            );
        }
        assert_eq!(
            [
                OP_DISPOSITION_V1,
                OP_DISPOSITIONS_V1,
                OP_MASK_V1,
                OP_RAISE_V1
            ],
            [6, 7, 8, 10]
        );
    }
}
