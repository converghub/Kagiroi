//! Unified Kernel stop record `KAGIROI_STOP_V1`.
//!
//! One fixed object: an 8-word header, then for each core a 64-word stop slot
//! and a 16-word progress slot. A core that enters the single Kernel stop
//! primitive claims its own slot (`Empty -> Writing`), writes only values the
//! stopping machine already holds, and publishes `Complete` with Release.
//! Every record is diagnostic only: it grants no retry, resume, acceptance or
//! release authority. An empty slot is not proof that a core did not stop.

pub const SYMBOL: &str = "KAGIROI_STOP_V1";
pub const MAGIC: u64 = u64::from_le_bytes(*b"KSTOP001");
pub const VERSION: u64 = 1;
pub const CORES: usize = 4;
pub const HEADER_WORDS: usize = 8;
pub const STOP_SLOT_WORDS: usize = 64;
pub const PROGRESS_SLOT_WORDS: usize = 16;
pub const CORE_WORDS: usize = STOP_SLOT_WORDS + PROGRESS_SLOT_WORDS;
pub const WORDS: usize = HEADER_WORDS + CORES * CORE_WORDS;
pub const BYTES: usize = WORDS * 8;
pub const ALIGN: usize = 64;
pub const SLOT_SHAPE: u64 = STOP_SLOT_WORDS as u64 | (PROGRESS_SLOT_WORDS as u64) << 32;
pub const HELD_CAPACITY: usize = 8;
pub const FRAME_CAPACITY: usize = 8;

const _: () = assert!(BYTES == 2624);

pub const fn stop_slot_word(core: usize) -> usize {
    HEADER_WORDS + core * CORE_WORDS
}

pub const fn progress_slot_word(core: usize) -> usize {
    stop_slot_word(core) + STOP_SLOT_WORDS
}

/// Header word indices.
pub mod header {
    pub const MAGIC: usize = 0;
    pub const VERSION: usize = 1;
    pub const CORES: usize = 2;
    pub const SLOT_SHAPE: usize = 3;
    pub const BOOT_IDENTITY: usize = 4;
    pub const STOP_SEQ: usize = 5;
    pub const BUILD_FLAGS: usize = 6;
    pub const COUNTER_FREQUENCY: usize = 7;
}

/// Header build flags (word 6).
pub mod build_flag {
    pub const FRAME_POINTERS: u64 = 1 << 0;
    pub const DIAGNOSTIC_BUILD: u64 = 1 << 1;
    pub const LOCK_WAIT_BOUND: u64 = 1 << 2;
    pub const BOOT_IDENTITY_PRESENT: u64 = 1 << 3;
    pub const COUNTER_FREQUENCY_PRESENT: u64 = 1 << 4;
    pub const PROGRESS_SLOTS: u64 = 1 << 5;
    pub const WITNESS_LOCKS: u64 = 1 << 6;
    pub const KNOWN: u64 = (1 << 7) - 1;
}

/// Stop slot word indices.
pub mod slot {
    pub const STATE: usize = 0;
    pub const SEQ: usize = 1;
    pub const CLASS: usize = 2;
    pub const CORE: usize = 3;
    pub const FILE: usize = 4;
    pub const LINE: usize = 5;
    pub const COLUMN: usize = 6;
    pub const DOMAIN: usize = 7;
    pub const REASON: usize = 8;
    pub const PRESENCE: usize = 9;
    pub const COUNTER: usize = 10;
    pub const PID: usize = 11;
    pub const HELD: usize = 12;
    pub const FRAMES: usize = 28;
    pub const HW: usize = 36;
    pub const ARCH: usize = 42;
    pub const LOCK_ID: usize = 43;
    pub const LOCK_OWNER_CORE: usize = 44;
    pub const LOCK_OWNER_FILE: usize = 45;
    pub const LOCK_OWNER_LINE: usize = 46;
    pub const LOCK_WAIT_START: usize = 47;
    /// Presence bits cover words `PRESENCE_FIRST..PRESENCE_END`.
    pub const PRESENCE_FIRST: usize = 10;
    pub const PRESENCE_END: usize = 48;
}

/// Progress slot word indices (relative to the progress slot).
pub mod progress {
    pub const SEQ: usize = 0;
    pub const PHASE: usize = 1;
    pub const PID: usize = 2;
    pub const SYSCALL: usize = 3;
    pub const TICK: usize = 4;
    pub const WAIT_LOCK: usize = 5;
    pub const WAIT_START: usize = 6;
    pub const WAIT_FILE: usize = 7;
    pub const WAIT_LINE: usize = 8;
    pub const USED: usize = 9;
}

/// Owner word of a Kernel witness lock (`crate::sync::Mutex`): bits 56..63
/// hold `core + 1` (0 = unowned, `CORE_UNRECORDED` = owned by a core the
/// architecture does not identify cheaply), bits 32..55 the line and bits
/// 0..31 the low half of the owner site's file id. The lock id a waiter
/// publishes is the address of this word.
pub mod lock_owner {
    pub const CORE_UNRECORDED: u64 = 0xff;
    const LINE_MASK: u64 = 0x00ff_ffff;

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub struct LockOwnerV1 {
        pub core: Option<u64>,
        pub line: u64,
        pub file_low32: u64,
    }

    #[inline]
    pub const fn encode(core: Option<usize>, file: u64, line: u32) -> u64 {
        let core_field = match core {
            Some(core) if (core as u64) < CORE_UNRECORDED - 1 => core as u64 + 1,
            _ => CORE_UNRECORDED,
        };
        core_field << 56 | (line as u64 & LINE_MASK) << 32 | (file & 0xffff_ffff)
    }

    pub const fn decode(word: u64) -> Option<LockOwnerV1> {
        let core_field = word >> 56;
        if core_field == 0 {
            return None;
        }
        Some(LockOwnerV1 {
            core: if core_field == CORE_UNRECORDED {
                None
            } else {
                Some(core_field - 1)
            },
            line: (word >> 32) & LINE_MASK,
            file_low32: word & 0xffff_ffff,
        })
    }
}

/// Parses the diagnostic lock-wait bound (counter ticks) a diagnostic build
/// passes explicitly: decimal digits only, non-zero, no overflow. The bound
/// is an operational value and never a source constant.
pub const fn parse_lock_wait_bound_ticks(text: &str) -> Option<u64> {
    let bytes = text.as_bytes();
    if bytes.is_empty() {
        return None;
    }
    let mut value = 0u64;
    let mut index = 0;
    while index < bytes.len() {
        let digit = bytes[index];
        if !digit.is_ascii_digit() {
            return None;
        }
        value = match value.checked_mul(10) {
            Some(value) => match value.checked_add((digit - b'0') as u64) {
                Some(value) => value,
                None => return None,
            },
            None => return None,
        };
        index += 1;
    }
    if value == 0 { None } else { Some(value) }
}

pub const fn presence_bit(word: usize) -> u64 {
    1 << (word - slot::PRESENCE_FIRST)
}

/// 64-bit FNV-1a of a compiler-provided source path. The host resolves it
/// against the same source generation; the Kernel never stores strings.
/// Inlinable so a witness-lock site folds its constant path at compile time.
#[inline]
pub const fn file_id(path: &[u8]) -> u64 {
    let mut hash = 0xcbf2_9ce4_8422_2325u64;
    let mut index = 0;
    while index < path.len() {
        hash ^= path[index] as u64;
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
        index += 1;
    }
    hash
}

macro_rules! closed_code {
    ($(#[$meta:meta])* $name:ident { $($variant:ident = $value:literal,)+ }) => {
        $(#[$meta])*
        #[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
        #[repr(u64)]
        pub enum $name {
            $($variant = $value,)+
        }

        impl $name {
            pub const ALL: &'static [Self] = &[$(Self::$variant,)+];

            pub const fn from_code(code: u64) -> Option<Self> {
                match code {
                    $($value => Some(Self::$variant),)+
                    _ => None,
                }
            }

            pub const fn name(self) -> &'static str {
                match self {
                    $(Self::$variant => stringify!($variant),)+
                }
            }
        }
    };
}

closed_code! {
    /// Closed stop class. New failure branches never add a class.
    StopClass {
        Invariant = 1,
        Panic = 2,
        HwException = 3,
        AllocError = 4,
        Quarantine = 5,
        Secondary = 6,
        LockWaitBound = 7,
        BootReject = 8,
    }
}

closed_code! {
    /// Closed reason namespace. Reasons are domain-local discriminants whose
    /// names come from the generated dictionary, not from this ABI.
    StopDomain {
        Boot = 1,
        Exception = 2,
        Runtime = 3,
        Proc = 4,
        Sched = 5,
        ExecutionRetirement = 6,
        ExecutionUserAccess = 7,
        Waitset = 8,
        Memory = 9,
        MappingLease = 10,
        Paging = 11,
        Cap = 12,
        Iommu = 13,
        Event = 14,
        Log = 15,
        Namespace = 16,
        ProtectedEndpoint = 17,
        Context = 18,
        Irq = 19,
        Syscall = 20,
        Compat = 21,
        Lock = 22,
        Platform = 23,
    }
}

closed_code! {
    /// Progress phase of a running core (progress slot word 1).
    ProgressPhase {
        ExceptionEntry = 1,
        SyscallDispatch = 2,
        UserReturn = 3,
        Idle = 4,
        LockWait = 5,
        Stopped = 6,
        Boot = 7,
    }
}

closed_code! {
    Arch {
        Aarch64 = 1,
        X86_64 = 2,
    }
}

closed_code! {
    CounterKind {
        PhysicalCount = 1,
        VirtualCount = 2,
        TimeStampCounter = 3,
    }
}

/// Generic held-value keys. Keys are open on the wire: an unknown non-zero
/// key decodes with its number and no name.
pub mod held_key {
    pub const PID: u16 = 1;
    pub const ROOT: u16 = 2;
    pub const INCARNATION: u16 = 3;
    pub const REVISION: u16 = 4;
    pub const GENERATION: u16 = 5;
    pub const PHASE: u16 = 6;
    pub const DETAIL: u16 = 7;
    pub const CODE: u16 = 8;
    pub const EXPECTED: u16 = 9;
    pub const ACTUAL: u16 = 10;
    pub const ADDRESS: u16 = 11;
    pub const LENGTH: u16 = 12;
    pub const ERRNO: u16 = 13;
    pub const CORE: u16 = 14;
    pub const RESERVATION_ID: u16 = 15;
    pub const NONCE: u16 = 16;
    pub const TOPOLOGY: u16 = 17;
    pub const SITE: u16 = 18;
    pub const KIND: u16 = 19;
    pub const TOKEN: u16 = 20;
    pub const STACK_LOW: u16 = 21;
    pub const STACK_HIGH: u16 = 22;
    pub const EMERGENCY_LOW: u16 = 23;
    pub const EMERGENCY_HIGH: u16 = 24;
    pub const FRAME_POINTER: u16 = 25;
    pub const TCR: u16 = 26;
    pub const X0: u16 = 27;
    pub const LAYOUT_SIZE: u16 = 28;
    pub const LAYOUT_ALIGN: u16 = 29;
    pub const SYSCALL: u16 = 30;
    pub const MASK: u16 = 31;
    pub const COUNT: u16 = 32;
    pub const INDEX: u16 = 33;
    pub const OWNER: u16 = 34;
    pub const STATUS: u16 = 35;
    pub const GATE_GENERATION: u16 = 36;
    pub const WRITER_CORE: u16 = 37;

    pub const fn name(key: u16) -> Option<&'static str> {
        Some(match key {
            PID => "pid",
            ROOT => "root",
            INCARNATION => "incarnation",
            REVISION => "revision",
            GENERATION => "generation",
            PHASE => "phase",
            DETAIL => "detail",
            CODE => "code",
            EXPECTED => "expected",
            ACTUAL => "actual",
            ADDRESS => "address",
            LENGTH => "length",
            ERRNO => "errno",
            CORE => "core",
            RESERVATION_ID => "reservation_id",
            NONCE => "nonce",
            TOPOLOGY => "topology",
            SITE => "site",
            KIND => "kind",
            TOKEN => "token",
            STACK_LOW => "stack_low",
            STACK_HIGH => "stack_high",
            EMERGENCY_LOW => "emergency_low",
            EMERGENCY_HIGH => "emergency_high",
            FRAME_POINTER => "frame_pointer",
            TCR => "tcr",
            X0 => "x0",
            LAYOUT_SIZE => "layout_size",
            LAYOUT_ALIGN => "layout_align",
            SYSCALL => "syscall",
            MASK => "mask",
            COUNT => "count",
            INDEX => "index",
            OWNER => "owner",
            STATUS => "status",
            GATE_GENERATION => "gate_generation",
            WRITER_CORE => "writer_core",
            _ => return None,
        })
    }
}

/// Hardware context words (stop slot words 36..42). AArch64 stores
/// ESR/FAR/ELR/SPSR/SP/LR; x86_64 stores RIP/CR2/error/RFLAGS/RSP/return.
pub const HW_WORDS: usize = 6;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HeldV1 {
    pub key: u16,
    pub value: u64,
}

impl HeldV1 {
    pub const fn new(key: u16, value: u64) -> Self {
        Self { key, value }
    }
}

/// The lock a `LockWaitBound` stop waited on. `owner_*` come from the lock's
/// owner word (`lock_owner`), so `owner_file` holds the low 32 bits of the
/// owner site's file id.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LockWaitV1 {
    pub lock: u64,
    pub owner_core: Option<u64>,
    pub owner_file: Option<u64>,
    pub owner_line: Option<u64>,
    pub wait_start: u64,
}

/// One complete stop slot. `held` and `frames` are prefix-filled.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StopRecordV1 {
    pub seq: u64,
    pub class: StopClass,
    pub core: u64,
    pub file: u64,
    pub line: u32,
    pub column: u32,
    pub domain: StopDomain,
    pub reason: u32,
    pub counter: Option<u64>,
    pub pid: Option<u64>,
    pub held: [Option<HeldV1>; HELD_CAPACITY],
    pub frames: [Option<u64>; FRAME_CAPACITY],
    pub hw: [Option<u64>; HW_WORDS],
    pub arch: Arch,
    pub counter_kind: Option<CounterKind>,
    pub cause_core: Option<u64>,
    pub lock: Option<LockWaitV1>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DecodeError {
    Length,
    Header,
    State,
    Class,
    Domain,
    Location,
    Presence,
    Held,
    Frames,
    Arch,
    ClassShape,
    Sequence,
    Reserved,
    Progress,
}

const ARCH_KIND_MASK: u64 = 0xff;
const ARCH_COUNTER_SHIFT: u64 = 8;
const ARCH_CAUSE_SHIFT: u64 = 16;
const ARCH_KNOWN_BITS: u64 = 0xff_ffff;

impl StopRecordV1 {
    /// A record with no optional fields; callers fill the rest.
    pub const fn new(
        seq: u64,
        class: StopClass,
        core: u64,
        file: u64,
        line: u32,
        column: u32,
        domain: StopDomain,
        reason: u32,
        arch: Arch,
    ) -> Self {
        Self {
            seq,
            class,
            core,
            file,
            line,
            column,
            domain,
            reason,
            counter: None,
            pid: None,
            held: [None; HELD_CAPACITY],
            frames: [None; FRAME_CAPACITY],
            hw: [None; HW_WORDS],
            arch,
            counter_kind: None,
            cause_core: None,
            lock: None,
        }
    }

    /// Published image with `state = Complete`.
    pub fn words(&self) -> [u64; STOP_SLOT_WORDS] {
        let mut w = [0u64; STOP_SLOT_WORDS];
        let mut presence = 0u64;
        let mut put = |w: &mut [u64; STOP_SLOT_WORDS], word: usize, value: Option<u64>| {
            if let Some(value) = value {
                w[word] = value;
                presence |= presence_bit(word);
            }
        };
        w[slot::STATE] = 2;
        w[slot::SEQ] = self.seq;
        w[slot::CLASS] = self.class as u64;
        w[slot::CORE] = self.core;
        w[slot::FILE] = self.file;
        w[slot::LINE] = self.line as u64;
        w[slot::COLUMN] = self.column as u64;
        w[slot::DOMAIN] = self.domain as u64;
        w[slot::REASON] = self.reason as u64;
        put(&mut w, slot::COUNTER, self.counter);
        put(&mut w, slot::PID, self.pid);
        for (index, held) in self.held.iter().enumerate() {
            put(
                &mut w,
                slot::HELD + 2 * index,
                held.map(|held| held.key as u64),
            );
            put(
                &mut w,
                slot::HELD + 2 * index + 1,
                held.map(|held| held.value),
            );
        }
        for (index, frame) in self.frames.iter().enumerate() {
            put(&mut w, slot::FRAMES + index, *frame);
        }
        for (index, value) in self.hw.iter().enumerate() {
            put(&mut w, slot::HW + index, *value);
        }
        let arch = self.arch as u64
            | self.counter_kind.map_or(0, |kind| kind as u64) << ARCH_COUNTER_SHIFT
            | self.cause_core.map_or(0, |core| core + 1) << ARCH_CAUSE_SHIFT;
        put(&mut w, slot::ARCH, Some(arch));
        if let Some(lock) = self.lock {
            put(&mut w, slot::LOCK_ID, Some(lock.lock));
            put(&mut w, slot::LOCK_OWNER_CORE, lock.owner_core);
            put(&mut w, slot::LOCK_OWNER_FILE, lock.owner_file);
            put(&mut w, slot::LOCK_OWNER_LINE, lock.owner_line);
            put(&mut w, slot::LOCK_WAIT_START, Some(lock.wait_start));
        }
        w[slot::PRESENCE] = presence;
        w
    }

    /// Strict decode of a `Complete` slot owned by `core`.
    pub fn decode(core: usize, w: &[u64; STOP_SLOT_WORDS]) -> Result<Self, DecodeError> {
        if w[slot::STATE] != 2 {
            return Err(DecodeError::State);
        }
        let class = StopClass::from_code(w[slot::CLASS]).ok_or(DecodeError::Class)?;
        let domain = StopDomain::from_code(w[slot::DOMAIN]).ok_or(DecodeError::Domain)?;
        if w[slot::SEQ] == 0 {
            return Err(DecodeError::Sequence);
        }
        if w[slot::CORE] != core as u64
            || w[slot::FILE] == 0
            || !(1..=u32::MAX as u64).contains(&w[slot::LINE])
            || !(1..=u32::MAX as u64).contains(&w[slot::COLUMN])
            || w[slot::REASON] > u32::MAX as u64
        {
            return Err(DecodeError::Location);
        }
        let presence = w[slot::PRESENCE];
        let allowed = (1u64 << (slot::PRESENCE_END - slot::PRESENCE_FIRST)) - 1;
        if presence & !allowed != 0 {
            return Err(DecodeError::Presence);
        }
        for (word, value) in w
            .iter()
            .enumerate()
            .take(slot::PRESENCE_END)
            .skip(slot::PRESENCE_FIRST)
        {
            if presence & presence_bit(word) == 0 && *value != 0 {
                return Err(DecodeError::Presence);
            }
        }
        if w[slot::PRESENCE_END..].iter().any(|value| *value != 0) {
            return Err(DecodeError::Reserved);
        }
        let get = |word: usize| (presence & presence_bit(word) != 0).then_some(w[word]);
        if presence & presence_bit(slot::PID) != 0 && w[slot::PID] > u32::MAX as u64 {
            return Err(DecodeError::Location);
        }
        let mut held = [None; HELD_CAPACITY];
        let mut ended = false;
        for (index, entry) in held.iter_mut().enumerate() {
            let key = get(slot::HELD + 2 * index);
            let value = get(slot::HELD + 2 * index + 1);
            match (key, value) {
                (None, None) => ended = true,
                (Some(key), Some(value)) if !ended && key != 0 && key <= u16::MAX as u64 => {
                    *entry = Some(HeldV1::new(key as u16, value));
                }
                _ => return Err(DecodeError::Held),
            }
        }
        let mut frames = [None; FRAME_CAPACITY];
        let mut ended = false;
        for (index, entry) in frames.iter_mut().enumerate() {
            match get(slot::FRAMES + index) {
                None => ended = true,
                Some(frame) if !ended && frame != 0 => *entry = Some(frame),
                _ => return Err(DecodeError::Frames),
            }
        }
        let hw: [Option<u64>; HW_WORDS] = core::array::from_fn(|index| get(slot::HW + index));
        let arch_word = get(slot::ARCH).ok_or(DecodeError::Arch)?;
        if arch_word & !ARCH_KNOWN_BITS != 0 {
            return Err(DecodeError::Arch);
        }
        let arch = Arch::from_code(arch_word & ARCH_KIND_MASK).ok_or(DecodeError::Arch)?;
        let counter_code = (arch_word >> ARCH_COUNTER_SHIFT) & 0xff;
        let counter_kind = match counter_code {
            0 => None,
            code => Some(CounterKind::from_code(code).ok_or(DecodeError::Arch)?),
        };
        let counter = get(slot::COUNTER);
        if counter.is_some() != counter_kind.is_some() {
            return Err(DecodeError::Arch);
        }
        let cause_core = match (arch_word >> ARCH_CAUSE_SHIFT) & 0xff {
            0 => None,
            plus_one => Some(plus_one - 1),
        };
        let lock_words = [
            get(slot::LOCK_ID),
            get(slot::LOCK_OWNER_CORE),
            get(slot::LOCK_OWNER_FILE),
            get(slot::LOCK_OWNER_LINE),
            get(slot::LOCK_WAIT_START),
        ];
        let lock = match lock_words {
            [
                Some(lock),
                owner_core,
                owner_file,
                owner_line,
                Some(wait_start),
            ] if lock != 0 => Some(LockWaitV1 {
                lock,
                owner_core,
                owner_file,
                owner_line,
                wait_start,
            }),
            [None, None, None, None, None] => None,
            _ => return Err(DecodeError::ClassShape),
        };
        let shape_valid = match class {
            StopClass::Secondary => {
                cause_core.is_some_and(|cause| cause < CORES as u64 && cause != core as u64)
            }
            _ => cause_core.is_none(),
        } && match class {
            StopClass::LockWaitBound => lock.is_some_and(|lock| {
                lock.owner_core.is_none_or(|owner| owner < CORES as u64)
                    && lock.owner_line.is_none_or(|line| line <= u32::MAX as u64)
            }),
            _ => lock.is_none(),
        } && match class {
            // A hardware stop carries at least the syndrome and return address.
            StopClass::HwException => hw[0].is_some() && hw[2].is_some(),
            _ => true,
        };
        if !shape_valid {
            return Err(DecodeError::ClassShape);
        }
        Ok(Self {
            seq: w[slot::SEQ],
            class,
            core: core as u64,
            file: w[slot::FILE],
            line: w[slot::LINE] as u32,
            column: w[slot::COLUMN] as u32,
            domain,
            reason: w[slot::REASON] as u32,
            counter,
            pid: get(slot::PID),
            held,
            frames,
            hw,
            arch,
            counter_kind,
            cause_core,
            lock,
        })
    }
}

/// Captured registers of an EL0 exception the Kernel could not deliver or
/// convert, rebuilt from one stop record. Hardware/TrapFrame values only:
/// never a root lifetime pin, resume permit or address-space authority.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct UserExceptionContextV1 {
    pub core: u64,
    pub full_pid: u32,
    pub root: u64,
    pub sp: u64,
    pub fp: u64,
    pub lr: u64,
    pub tcr_el1: u64,
    pub x0: u64,
    pub esr: u64,
    pub elr: u64,
    pub spsr: u64,
}

impl StopRecordV1 {
    pub fn held_value(&self, key: u16) -> Option<u64> {
        self.held
            .iter()
            .flatten()
            .find(|held| held.key == key)
            .map(|held| held.value)
    }

    /// An AArch64 hardware stop taken from EL0t (SPSR mode 0) that carries
    /// the trap's PID, root, FP, TCR and x0. Anything else is not a user
    /// exception context.
    pub fn user_exception_context(&self) -> Option<UserExceptionContextV1> {
        if self.class != StopClass::HwException
            || self.domain != StopDomain::Exception
            || self.arch != Arch::Aarch64
        {
            return None;
        }
        let [
            Some(esr),
            Some(_far),
            Some(elr),
            Some(spsr),
            Some(sp),
            Some(lr),
        ] = self.hw
        else {
            return None;
        };
        if spsr & 0xf != 0 {
            return None;
        }
        let pid = self.held_value(held_key::PID)?;
        Some(UserExceptionContextV1 {
            core: self.core,
            full_pid: u32::try_from(pid).ok()?,
            root: self.held_value(held_key::ROOT)?,
            sp,
            fp: self.held_value(held_key::FRAME_POINTER)?,
            lr,
            tcr_el1: self.held_value(held_key::TCR)?,
            x0: self.held_value(held_key::X0)?,
            esr,
            elr,
            spsr,
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LockWaitProgressV1 {
    pub lock: u64,
    pub start: u64,
    pub file: u64,
    pub line: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ProgressV1 {
    pub seq: u64,
    pub phase: ProgressPhase,
    pub pid: Option<u64>,
    pub syscall: Option<u64>,
    pub tick: u64,
    pub wait: Option<LockWaitProgressV1>,
}

impl ProgressV1 {
    pub fn decode(w: &[u64; PROGRESS_SLOT_WORDS]) -> Result<Option<Self>, DecodeError> {
        if w[progress::USED..].iter().any(|value| *value != 0) {
            return Err(DecodeError::Reserved);
        }
        if w[progress::SEQ] == 0 {
            return if w.iter().all(|value| *value == 0) {
                Ok(None)
            } else {
                Err(DecodeError::Progress)
            };
        }
        let phase = ProgressPhase::from_code(w[progress::PHASE]).ok_or(DecodeError::Progress)?;
        let wait = match w[progress::WAIT_LOCK] {
            0 if w[progress::WAIT_START..progress::USED]
                .iter()
                .all(|value| *value == 0) =>
            {
                None
            }
            0 => return Err(DecodeError::Progress),
            lock => Some(LockWaitProgressV1 {
                lock,
                start: w[progress::WAIT_START],
                file: w[progress::WAIT_FILE],
                line: w[progress::WAIT_LINE],
            }),
        };
        Ok(Some(Self {
            seq: w[progress::SEQ],
            phase,
            pid: (w[progress::PID] != 0).then_some(w[progress::PID]),
            syscall: (w[progress::SYSCALL] != 0).then(|| w[progress::SYSCALL] - 1),
            tick: w[progress::TICK],
            wait,
        }))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SlotV1 {
    Empty,
    /// Claimed but not published: a re-entered or interrupted stop. The raw
    /// words stay as partial evidence; no field is interpreted.
    Writing([u64; STOP_SLOT_WORDS]),
    Complete(StopRecordV1),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CoreV1 {
    pub stop: SlotV1,
    pub progress: Option<ProgressV1>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SnapshotV1 {
    pub boot_identity: Option<u64>,
    pub stop_seq: u64,
    pub build_flags: u64,
    pub counter_frequency: Option<u64>,
    pub cores: [CoreV1; CORES],
}

pub const fn initial_header(build_flags: u64) -> [u64; HEADER_WORDS] {
    [
        MAGIC,
        VERSION,
        CORES as u64,
        SLOT_SHAPE,
        0,
        0,
        build_flags,
        0,
    ]
}

fn word(bytes: &[u8], index: usize) -> u64 {
    u64::from_le_bytes(bytes[index * 8..index * 8 + 8].try_into().unwrap())
}

pub fn decode(bytes: &[u8]) -> Result<SnapshotV1, DecodeError> {
    if bytes.len() != BYTES {
        return Err(DecodeError::Length);
    }
    let flags = word(bytes, header::BUILD_FLAGS);
    let boot_identity = word(bytes, header::BOOT_IDENTITY);
    let frequency = word(bytes, header::COUNTER_FREQUENCY);
    if word(bytes, header::MAGIC) != MAGIC
        || word(bytes, header::VERSION) != VERSION
        || word(bytes, header::CORES) != CORES as u64
        || word(bytes, header::SLOT_SHAPE) != SLOT_SHAPE
        || flags & !build_flag::KNOWN != 0
        || (flags & build_flag::BOOT_IDENTITY_PRESENT == 0 && boot_identity != 0)
        || (flags & build_flag::COUNTER_FREQUENCY_PRESENT == 0 && frequency != 0)
        || (flags & build_flag::COUNTER_FREQUENCY_PRESENT != 0 && frequency == 0)
    {
        return Err(DecodeError::Header);
    }
    let stop_seq = word(bytes, header::STOP_SEQ);
    let mut cores = [CoreV1 {
        stop: SlotV1::Empty,
        progress: None,
    }; CORES];
    let mut seen = [0u64; CORES];
    for (core, entry) in cores.iter_mut().enumerate() {
        let stop: [u64; STOP_SLOT_WORDS] =
            core::array::from_fn(|index| word(bytes, stop_slot_word(core) + index));
        entry.stop = match stop[slot::STATE] {
            0 if stop.iter().all(|value| *value == 0) => SlotV1::Empty,
            0 => return Err(DecodeError::State),
            1 => SlotV1::Writing(stop),
            2 => {
                let record = StopRecordV1::decode(core, &stop)?;
                if record.seq > stop_seq {
                    return Err(DecodeError::Sequence);
                }
                seen[core] = record.seq;
                SlotV1::Complete(record)
            }
            _ => return Err(DecodeError::State),
        };
        let progress: [u64; PROGRESS_SLOT_WORDS] =
            core::array::from_fn(|index| word(bytes, progress_slot_word(core) + index));
        entry.progress = ProgressV1::decode(&progress)?;
    }
    // Each published sequence number is unique; claimed-but-unpublished
    // slots may hold numbers that never complete.
    for (index, left) in seen.iter().enumerate() {
        if *left != 0 && seen[index + 1..].contains(left) {
            return Err(DecodeError::Sequence);
        }
    }
    Ok(SnapshotV1 {
        boot_identity: (flags & build_flag::BOOT_IDENTITY_PRESENT != 0).then_some(boot_identity),
        stop_seq,
        build_flags: flags,
        counter_frequency: (flags & build_flag::COUNTER_FREQUENCY_PRESENT != 0)
            .then_some(frequency),
        cores,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    extern crate alloc;
    use alloc::vec::Vec;

    fn image(flags: u64, slots: &[(usize, [u64; STOP_SLOT_WORDS])], seq: u64) -> Vec<u8> {
        let mut words = [0u64; WORDS];
        words[..HEADER_WORDS].copy_from_slice(&initial_header(flags));
        words[header::STOP_SEQ] = seq;
        for (core, slot) in slots {
            words[stop_slot_word(*core)..stop_slot_word(*core) + STOP_SLOT_WORDS]
                .copy_from_slice(slot);
        }
        words.iter().flat_map(|word| word.to_le_bytes()).collect()
    }

    fn record(core: u64, seq: u64) -> StopRecordV1 {
        let mut record = StopRecordV1::new(
            seq,
            StopClass::Invariant,
            core,
            file_id(b"kernel/src/proc/arch/aarch64.rs"),
            3350,
            5,
            StopDomain::Proc,
            1,
            Arch::Aarch64,
        );
        record.counter = Some(0x1234);
        record.counter_kind = Some(CounterKind::VirtualCount);
        record.pid = Some(0x1006);
        record.held[0] = Some(HeldV1::new(held_key::ROOT, 0x4000_0000));
        record.held[1] = Some(HeldV1::new(held_key::REVISION, 7));
        record.frames[0] = Some(0x4010_0004);
        record.frames[1] = Some(0x4020_0008);
        record
    }

    #[test]
    fn complete_record_roundtrips_with_only_present_fields() {
        let record = record(2, 1);
        let words = record.words();
        assert_eq!(words[slot::STATE], 2);
        assert_eq!(StopRecordV1::decode(2, &words), Ok(record));
        let snapshot = decode(&image(build_flag::FRAME_POINTERS, &[(2, words)], 1)).unwrap();
        assert_eq!(snapshot.cores[2].stop, SlotV1::Complete(record));
        assert_eq!(snapshot.cores[0].stop, SlotV1::Empty);
        assert_eq!(snapshot.boot_identity, None);
        assert_eq!(snapshot.counter_frequency, None);
    }

    #[test]
    fn unknown_class_domain_location_and_old_version_are_rejected() {
        let base = record(1, 1).words();
        let mut class = base;
        class[slot::CLASS] = 9;
        assert_eq!(StopRecordV1::decode(1, &class), Err(DecodeError::Class));
        let mut domain = base;
        domain[slot::DOMAIN] = 0;
        assert_eq!(StopRecordV1::decode(1, &domain), Err(DecodeError::Domain));
        for (word, value) in [
            (slot::LINE, 0),
            (slot::LINE, u32::MAX as u64 + 1),
            (slot::COLUMN, 0),
            (slot::FILE, 0),
            (slot::REASON, u32::MAX as u64 + 1),
            (slot::CORE, 3),
        ] {
            let mut bad = base;
            bad[word] = value;
            assert_eq!(
                StopRecordV1::decode(1, &bad),
                Err(DecodeError::Location),
                "{word}"
            );
        }
        let mut bytes = image(0, &[(1, base)], 1);
        bytes[8..16].copy_from_slice(&0u64.to_le_bytes());
        assert_eq!(decode(&bytes), Err(DecodeError::Header));
        let mut magic = image(0, &[], 0);
        magic[0] ^= 1;
        assert_eq!(decode(&magic), Err(DecodeError::Header));
        assert_eq!(decode(&magic[..BYTES - 8]), Err(DecodeError::Length));
    }

    #[test]
    fn writing_slot_stays_partial_and_is_not_decoded_as_a_record() {
        let mut partial = [0u64; STOP_SLOT_WORDS];
        partial[slot::STATE] = 1;
        partial[slot::SEQ] = 4;
        let snapshot = decode(&image(0, &[(3, partial)], 4)).unwrap();
        assert_eq!(snapshot.cores[3].stop, SlotV1::Writing(partial));
        assert_eq!(StopRecordV1::decode(3, &partial), Err(DecodeError::State));
        let mut unknown = partial;
        unknown[slot::STATE] = 3;
        assert_eq!(
            decode(&image(0, &[(3, unknown)], 4)),
            Err(DecodeError::State)
        );
        let mut dirty_empty = [0u64; STOP_SLOT_WORDS];
        dirty_empty[slot::SEQ] = 1;
        assert_eq!(
            decode(&image(0, &[(0, dirty_empty)], 1)),
            Err(DecodeError::State)
        );
    }
}
