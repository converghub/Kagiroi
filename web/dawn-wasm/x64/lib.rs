//! One private x86-64 CPU per thread. Web Workers use a fresh module per run.
//! The native console creates fresh state for each trial. No host pointers
//! or host operations are available through the instruction set.
use remu64::memory::MemoryTrait;
use remu64::{EmulatorError, Engine, EngineMode, HookAction, HookManager, OwnedMemory, Permission};
use std::cell::RefCell;

const BUFFER: usize = 65536;
const HEAP_LIMIT: usize = 128 * 1024 * 1024;
const CALLS: u64 = 0x7fff_0000_0000;
const MAX_INSNS: u32 = 50_000_000;
type Machine = Engine<OwnedMemory>;

struct State {
    vm: Machine,
    buffer: Box<[u8]>,
    allocated: usize,
    maps: usize,
    instructions: u32,
    error_len: usize,
}

impl State {
    fn fresh() -> Self {
        Self {
            vm: Machine::new(EngineMode::Mode64),
            buffer: vec![0; BUFFER].into_boxed_slice(),
            allocated: 0,
            maps: 0,
            instructions: 0,
            error_len: 0,
        }
    }
}

thread_local! {
    static STATE: RefCell<State> = RefCell::new(State::fresh());
}

pub(crate) fn reset() {
    STATE.with_borrow_mut(|s| *s = State::fresh());
}

// Only the current private virtual address space contributes to this
// budget. A compatibility call must never expose host memory statistics.
pub(crate) fn memory_budget() -> (usize, usize) {
    STATE.with_borrow(|s| (HEAP_LIMIT, HEAP_LIMIT - s.allocated))
}

// Queries cover only this session's virtual maps. A guard is distinct from
// a hole, and neither case requires attempting to read the underlying data.
pub(crate) fn guest_span(at: u64) -> Option<(u64, bool)> {
    STATE.with_borrow(|s| {
        let region = s.vm.memory.find_region(at)?;
        Some((
            region.address.checked_add(region.data.len() as u64)?,
            region.permissions.contains(Permission::READ),
        ))
    })
}

#[test]
fn guest_spans_distinguish_readable_guards_and_holes() {
    reset();
    assert_eq!(guest_span(0x1000), None);
    assert!(guest_map(0x1000, 8192));
    assert!(guest_map(0x3000, 4096));
    assert!(seal(0x3000, 4096, 0));
    assert_eq!(guest_span(0xfff), None);
    assert_eq!(guest_span(0x1000), Some((0x3000, true)));
    assert_eq!(guest_span(0x2fff), Some((0x3000, true)));
    assert_eq!(guest_span(0x3000), Some((0x4000, false)));
    assert_eq!(guest_span(0x4000), None);
    assert_eq!(guest_span(u64::MAX), None);
    reset();
    assert_eq!(guest_span(0x3000), None);
}

pub(crate) fn read(address: u64, out: &mut [u8]) -> bool {
    STATE.with_borrow_mut(|s| s.vm.memory.read(address, out).is_ok())
}

pub(crate) fn write(address: u64, data: &[u8]) -> bool {
    STATE.with_borrow_mut(|s| s.vm.memory.write(address, data).is_ok())
}

pub(crate) fn error() -> String {
    STATE.with_borrow(|s| String::from_utf8_lossy(&s.buffer[..s.error_len]).into_owned())
}

#[unsafe(no_mangle)]
pub extern "C" fn transfer() -> *const u8 {
    STATE.with_borrow(|s| s.buffer.as_ptr())
}

#[unsafe(no_mangle)]
pub extern "C" fn guest_map(addr: u64, size: usize) -> bool {
    STATE.with_borrow_mut(|s| {
        if addr < 4096
            || addr & 4095 != 0
            || size == 0
            || size & 4095 != 0
            || addr >= CALLS
            || size > HEAP_LIMIT - s.allocated
            || addr + size as u64 > CALLS
            || s.maps >= 1024
        {
            return false;
        }
        if s.vm
            .memory
            .map(addr, size, Permission::READ | Permission::WRITE)
            .is_err()
        {
            return false;
        }
        s.allocated += size;
        s.maps += 1;
        true
    })
}

// remu64's protect applies to every overlapping region. Sealing is one-way,
// over exactly one previously mapped region, and never grants write+execute.
#[unsafe(no_mangle)]
pub extern "C" fn seal(addr: u64, size: usize, flags: u32) -> bool {
    STATE.with_borrow_mut(|s| {
        if !matches!(flags, 0 | 1 | 5) {
            return false;
        }
        let Some(region) = s.vm.memory.find_region(addr) else {
            return false;
        };
        if region.address != addr
            || region.data.len() != size
            || !region.permissions.contains(Permission::WRITE)
        {
            return false;
        }
        s.vm.memory
            .protect(addr, size, Permission::from_bits_retain(flags))
            .is_ok()
    })
}

// Only entire writable data regions are releasable. In particular the
// decoder cache never has to track a mapping or permission change for RX.
#[unsafe(no_mangle)]
pub extern "C" fn release_data(addr: u64, size: usize) -> bool {
    STATE.with_borrow_mut(|s| {
        let Some(region) = s.vm.memory.find_region(addr) else {
            return false;
        };
        if region.address != addr
            || region.data.len() != size
            || !region.permissions.contains(Permission::WRITE)
            || s.vm.memory.unmap(addr, size).is_err()
        {
            return false;
        }
        s.allocated -= size;
        s.maps -= 1;
        true
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn copy_in(addr: u64, len: usize) -> bool {
    STATE.with_borrow_mut(|s| len <= BUFFER && s.vm.memory.write(addr, &s.buffer[..len]).is_ok())
}

#[unsafe(no_mangle)]
pub extern "C" fn copy_out(addr: u64, len: usize) -> bool {
    STATE.with_borrow_mut(|s| len <= BUFFER && s.vm.memory.read(addr, &mut s.buffer[..len]).is_ok())
}

#[unsafe(no_mangle)]
pub extern "C" fn reg(index: usize) -> u64 {
    STATE.with_borrow(|s| match index {
        0..=15 => s.vm.cpu.regs[index],
        16 => s.vm.cpu.rip,
        17 => s.vm.cpu.segments.fs.base,
        18 => s.vm.cpu.segments.gs.base,
        _ => 0,
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn set_reg(index: usize, value: u64) {
    STATE.with_borrow_mut(|s| match index {
        0..=15 => s.vm.cpu.regs[index] = value,
        16 => s.vm.cpu.rip = value,
        17 => s.vm.cpu.segments.fs.base = value,
        18 => s.vm.set_gs_base(value),
        _ => (),
    })
}

// Win64 preserves only the low half of YMM6..15. These snapshots never
// leave the interpreter and are not exported as a Wasm calling convention.
// The CPU, like its FXSAVE support, implements one masked MXCSR mode.
const WIN64_MXCSR: u32 = 0x1f80;

// Win64 places the first four FP parameters in the low lanes of XMM0..3.
// Only the typed CRT adapter supplies the slot. No guest-controlled index.
pub(crate) fn win64_double_bits(index: usize) -> u64 {
    STATE.with_borrow(|s| s.vm.cpu.ymm_regs[index][0] as u64)
}

pub(crate) fn win64_return_double(bits: u64) {
    STATE.with_borrow_mut(|s| {
        let lane = &mut s.vm.cpu.ymm_regs[0][0];
        *lane = (*lane & !u128::from(u64::MAX)) | u128::from(bits);
    });
}

pub(crate) fn win64_saved_fp() -> (u32, u16, [u128; 10]) {
    STATE.with_borrow(|s| {
        let cpu = &s.vm.cpu;
        (
            WIN64_MXCSR,
            cpu.fpu.control_word,
            std::array::from_fn(|i| cpu.ymm_regs[i + 6][0]),
        )
    })
}

pub(crate) fn win64_restore_fp(mxcsr: u32, control: u16, xmm: [u128; 10]) -> bool {
    if mxcsr != WIN64_MXCSR {
        return false;
    }
    STATE.with_borrow_mut(|s| {
        let cpu = &mut s.vm.cpu;
        cpu.fpu.control_word = control;
        for (dst, src) in cpu.ymm_regs[6..16].iter_mut().zip(xmm) {
            dst[0] = src;
        }
    });
    true
}

struct Stops {
    remaining: u32,
    reason: u32,
}

impl HookManager<OwnedMemory> for Stops {
    fn on_pre_code(&mut self, vm: &mut Machine, pc: u64) -> remu64::Result<HookAction> {
        if self.reason == 0 {
            if (CALLS..CALLS + 65536).contains(&pc) {
                self.reason = 2;
            } else if self.remaining == 0 {
                self.reason = 3;
            } else {
                self.remaining -= 1;
                vm.dawn_tick = MAX_INSNS - self.remaining;
                return Ok(HookAction::Continue);
            }
        }
        Ok(HookAction::Stop)
    }

    fn on_interrupt(&mut self, vm: &mut Machine, number: u64, _: usize) -> remu64::Result<()> {
        // remu64 also uses 0x80 for the 32-bit int instruction, with a different ABI.
        if number != 0x80 || vm.memory.read_u16(vm.cpu.rip.wrapping_sub(2))? != 0x050f {
            return Err(EmulatorError::HookError(format!("interrupt {number:#x}")));
        }
        self.reason = 1;
        Ok(())
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn enable_cache() {
    STATE.with_borrow_mut(|s| s.vm.dawn_cache.enable())
}

#[unsafe(no_mangle)]
pub extern "C" fn cache_hits() -> u32 {
    STATE.with_borrow(|s| s.vm.dawn_cache.hits)
}

#[unsafe(no_mangle)]
pub extern "C" fn instructions() -> u32 {
    STATE.with_borrow(|s| s.instructions)
}

#[unsafe(no_mangle)]
pub extern "C" fn error_len() -> usize {
    STATE.with_borrow(|s| s.error_len)
}

#[unsafe(no_mangle)]
pub extern "C" fn resume() -> u32 {
    STATE.with_borrow_mut(|s| {
        let mut stops = Stops {
            remaining: MAX_INSNS - s.instructions,
            reason: 0,
        };
        let result = s.vm.emu_resume_with_hooks(&mut stops);
        s.instructions = MAX_INSNS - stops.remaining;
        match result {
            Ok(()) => stops.reason,
            Err(e) => {
                let message = format!("{e} (RIP={:#x})", s.vm.cpu.rip);
                s.error_len = message.len().min(BUFFER);
                s.buffer[..s.error_len].copy_from_slice(&message.as_bytes()[..s.error_len]);
                4
            }
        }
    })
}

// A changed machine tag does not transcode a program. Before granting the
// Run action, decode the start of the first basic block without executing it.
// Require a direct jump/call target to land on executable memory. This is
// only a format diagnostic, never an authorization to leave the sandbox.
#[unsafe(no_mangle)]
pub extern "C" fn entry_ok() -> bool {
    use iced_x86::{Decoder, DecoderOptions, FlowControl, OpKind};
    STATE.with_borrow(|s| {
        let executable = |address| {
            s.vm.memory
                .permissions(address)
                .is_ok_and(|p| p.contains(Permission::EXEC))
        };
        let mut pc = s.vm.cpu.rip;
        for _ in 0..32 {
            let mut bytes = [0; 15];
            let mut count = 0;
            for b in &mut bytes {
                let addr = pc + count as u64;
                if !executable(addr) {
                    break;
                }
                let Ok(v) = s.vm.memory.read_u8(addr) else {
                    return false;
                };
                *b = v;
                count += 1;
            }
            let op = Decoder::with_ip(64, &bytes[..count], pc, DecoderOptions::NONE).decode();
            if op.is_invalid() {
                return false;
            }
            if op.flow_control() != FlowControl::Next {
                return !matches!(
                    op.op0_kind(),
                    OpKind::NearBranch64 | OpKind::NearBranch32 | OpKind::NearBranch16
                ) || executable(op.near_branch_target());
            }
            pc = op.next_ip();
        }
        true
    })
}

#[test]
fn win64_double_results_keep_other_lanes() {
    reset();
    STATE.with_borrow_mut(|s| {
        s.vm.cpu.ymm_regs[0] = [u128::MAX, 21];
        s.vm.cpu.ymm_regs[1][0] = u128::from(17.0_f64.to_bits());
    });
    assert_eq!(win64_double_bits(1), 17.0_f64.to_bits());
    for bits in [(-0.0_f64).to_bits(), 0xfff8_0000_0000_0011, 0] {
        win64_return_double(bits);
        assert_eq!(win64_double_bits(0), bits);
        assert_eq!(win64_double_bits(1), 17.0_f64.to_bits());
        STATE.with_borrow(|s| {
            assert_eq!(s.vm.cpu.ymm_regs[0][0] >> 64, u128::from(u64::MAX));
            assert_eq!(s.vm.cpu.ymm_regs[0][1], 21);
        });
    }
}

#[test]
fn win64_nonvolatile_state_is_private_and_restored_exactly() {
    reset();
    let initial = win64_saved_fp();
    let lanes = std::array::from_fn(|i| u128::MAX - i as u128);
    STATE.with_borrow_mut(|s| {
        let cpu = &mut s.vm.cpu;
        cpu.ymm_regs[5][0] = 41;
        cpu.ymm_regs[6][1] = 79;
        cpu.fpu.status_word = 5;
    });
    assert!(!win64_restore_fp(0x1f81, 0x077f, lanes));
    assert_eq!(win64_saved_fp(), initial);
    assert!(win64_restore_fp(0x1f80, 0x077f, lanes));
    assert_eq!(win64_saved_fp(), (0x1f80, 0x077f, lanes));
    STATE.with_borrow(|s| {
        assert_eq!(s.vm.cpu.ymm_regs[5][0], 41);
        assert_eq!(s.vm.cpu.ymm_regs[6][1], 79);
        assert_eq!(s.vm.cpu.fpu.status_word, 5);
    });
    reset();
    assert_eq!(win64_saved_fp(), initial);
}

#[test]
fn fninit_resets_only_the_x87_environment() {
    reset();
    assert!(guest_map(4096, 4096));
    assert!(write(4096, &[0xdb, 0xe3, 0x0f, 0x05]));
    assert!(seal(4096, 4096, 5));
    let values = [1., -2., 3., 4., 5., 6., 7., 8.];
    STATE.with_borrow_mut(|s| {
        let fpu = &mut s.vm.cpu.fpu;
        fpu.st_regs = values;
        fpu.control_word = 0x077f;
        fpu.status_word = 0x3881;
        fpu.top = 7;
        fpu.tag_word = 0;
        s.vm.cpu.rip = 4096;
    });
    assert_eq!(resume(), 1, "{}", error());
    STATE.with_borrow(|s| {
        let fpu = &s.vm.cpu.fpu;
        assert_eq!(fpu.st_regs, values);
        assert_eq!(fpu.control_word, 0x037f);
        assert_eq!(fpu.status_word, 0);
        assert_eq!(fpu.top, 0);
        assert_eq!(fpu.tag_word, 0xffff);
    });
    reset();
}

#[test]
fn a_guest_detects_only_the_virtual_cpu_and_reads_its_own_clock() {
    // The ABI return address avoids a SYSCALL clobbering RCX.
    let query = |code: &[u8], leaf: u32, cached: bool| {
        reset();
        if cached {
            enable_cache();
        }
        assert!(guest_map(4096, 4096));
        assert!(write(4096, code));
        assert!(write(4096 + code.len() as u64, &[0xff, 0xe6])); // jmp rsi
        assert!(seal(4096, 4096, 5));
        for i in 0..4 {
            set_reg(i, u64::MAX << 32);
        }
        set_reg(0, reg(0) | u64::from(leaf));
        set_reg(6, CALLS);
        set_reg(16, 4096);
        assert_eq!(resume(), 2, "{}", error());
        [reg(0), reg(3), reg(1), reg(2)]
    };
    for cached in [false, true] {
        let cpuid = [0x0f, 0xa2];
        let features = query(&cpuid, 1, cached);
        assert!(features.iter().all(|n| *n <= u32::MAX as u64));
        let vendor = query(&cpuid, 0, cached);
        let hypervisor = query(&cpuid, 0x4000_0000, cached);
        let words = |ids: [u64; 3]| ids.map(|id| (id as u32).to_le_bytes()).concat();
        assert_eq!(words([vendor[1], vendor[3], vendor[2]]), b"GenuineIntel");
        assert_eq!(
            words([hypervisor[1], hypervisor[2], hypervisor[3]]),
            b"KagiroiDawn "
        );
        assert_eq!(features[2], 1 << 31); // Virtual CPU without XSAVE, OSXSAVE, AVX or RDRAND.
        assert_eq!(query(&cpuid, 7, cached), [0; 4]);
        assert_eq!(query(&cpuid, 13, cached), [0; 4]);
        let before = query(&[0x0f, 0x31], 0, cached);
        assert_eq!((before[0], before[3]), (1, 0));
        let later = query(&[0x90, 0x0f, 0x01, 0xf9], 0, cached);
        assert_eq!((later[0], later[2], later[3]), (2, 0, 0));
    }
    reset();
}

#[test]
fn sse_half_moves_access_exactly_eight_bytes_and_preserve_other_lanes() {
    const A: u128 = 0x01234567_89abcdef_3456789a_bcdef012;
    const B: u128 = 0x8899aabb_ccddeeff_11112222_33334444;
    const M: u64 = 0xdecafbad_c001f00d;
    const LOW: u128 = u64::MAX as u128;
    for cached in [false, true] {
        let run = |bytes: &[u8], offset: u64, ro: bool, stop: u32| {
            reset();
            if cached {
                enable_cache();
            }
            assert!(guest_map(4096, 4096));
            assert!(guest_map(8192, 4096));
            assert!(write(4096, bytes));
            assert!(write(4096 + bytes.len() as u64, &[0xff, 0xe6]));
            assert!(seal(4096, 4096, 5));
            assert!(write(12280, &M.to_le_bytes()));
            if ro {
                assert!(seal(8192, 4096, 1));
            }
            STATE.with_borrow_mut(|s| {
                s.vm.cpu.ymm_regs[0] = [A, !B];
                s.vm.cpu.ymm_regs[1] = [B, !A];
            });
            set_reg(6, CALLS);
            set_reg(7, 12280 + offset);
            set_reg(16, 4096);
            assert_eq!(resume(), stop, "{}", error());
            let dst = STATE.with_borrow(|s| {
                assert_eq!(s.vm.cpu.ymm_regs[0][1], !B);
                assert_eq!(s.vm.cpu.ymm_regs[1], [B, !A]);
                s.vm.cpu.ymm_regs[0][0]
            });
            let mut data = [0; 8];
            assert!(read(12280, &mut data));
            (dst, u64::from_le_bytes(data))
        };
        for prefix in [&[][..], &[0x66][..]] {
            let op = |byte| [prefix, &[0x0f, byte, 0x07]].concat();
            assert_eq!(
                run(&op(0x16), 0, true, 2),
                ((A & LOW) | (u128::from(M) << 64), M)
            );
            assert_eq!(run(&op(0x12), 0, true, 2), ((A & !LOW) | u128::from(M), M));
            assert_eq!(run(&op(0x17), 0, false, 2), (A, (A >> 64) as u64));
            assert_eq!(run(&op(0x13), 0, false, 2), (A, A as u64));
            assert_eq!(run(&op(0x16), 1, true, 4), (A, M));
            assert_eq!(run(&op(0x17), 1, false, 4), (A, M));
            assert_eq!(run(&op(0x17), 0, true, 4), (A, M));
        }
        assert_eq!(
            run(&[0x0f, 0x12, 0xc1], 0, false, 2),
            ((A & !LOW) | (B >> 64), M)
        );
        assert_eq!(
            run(&[0x0f, 0x12, 0xc0], 0, false, 2),
            ((A & !LOW) | (A >> 64), M)
        );
        for n in [0u8, 1, 7, 8, 15, 16, 17, 255] {
            let expected = if n >= 16 { 0 } else { A << (n * 8) };
            assert_eq!(run(&[0x66, 0x0f, 0x73, 0xf8, n], 0, true, 2), (expected, M));
        }
    }
    reset();
}

#[test]
fn legacy_state_transfer_is_atomic_and_uses_physical_tags() {
    let numbers = [
        f64::from_bits(1),
        -0.,
        f64::MAX,
        1.,
        -1.5,
        f64::NEG_INFINITY,
        f64::from_bits(0xfff8000000000001),
        f64::MIN_POSITIVE,
    ];
    for cached in [false, true] {
        for rex in [false, true] {
            reset();
            if cached {
                enable_cache();
            }
            assert!(guest_map(4096, 4096));
            assert!(guest_map(8192, 4096));
            assert!(guest_map(12288, 4096));
            let prefix = if rex { 0x48 } else { 0x90 };
            assert!(write(4096, &[prefix, 0x0f, 0xae, 0x07, 0xff, 0xe6]));
            assert!(write(4128, &[prefix, 0x0f, 0xae, 0x0f, 0xff, 0xe6]));
            assert!(seal(4096, 4096, 5));
            let run = |pc: u64, addr: u64, expected: u32| {
                set_reg(6, CALLS);
                set_reg(7, addr);
                set_reg(16, pc);
                assert_eq!(resume(), expected, "{}", error());
            };
            let addr = 12288 - 128;
            assert!(write(addr, &[0xdb; 512]));
            STATE.with_borrow_mut(|s| {
                let cpu = &mut s.vm.cpu;
                cpu.fpu.st_regs = numbers;
                cpu.fpu.top = 3;
                cpu.fpu.control_word = 0x037f;
                cpu.fpu.status_word = 0x21;
                cpu.fpu.tag_word = 3 << 14;
                for i in 0..16 {
                    cpu.ymm_regs[i] = [u128::MAX - i as u128, 17];
                }
            });
            run(4096, addr + 1, 4);
            run(4096, addr, 2);
            let mut buf = [0; 512];
            assert!(read(addr, &mut buf));
            assert_eq!(&buf[..5], &[0x7f, 3, 0x21, 0x18, 0x7f]);
            assert_eq!(&buf[24..28], &0x1f80u32.to_le_bytes());
            assert_eq!(&buf[32..42], &[0, 0, 0, 0, 0, 0, 0, 0x80, 0xff, 0x3f]);
            assert_eq!(&buf[400..416], &(u128::MAX - 15).to_le_bytes());
            assert_eq!(&buf[464..], &[0xdb; 48]);
            STATE.with_borrow_mut(|s| {
                let cpu = &mut s.vm.cpu;
                cpu.fpu = Default::default();
                cpu.ymm_regs.fill([0, 29]);
            });
            run(4128, addr, 2);
            STATE.with_borrow(|s| {
                let cpu = &s.vm.cpu;
                assert_eq!(cpu.fpu.top, 3);
                assert_eq!(cpu.fpu.status_word, 0x1821);
                assert_eq!(cpu.fpu.tag_word, 3 << 14 | 2 << 12 | 2 << 10 | 1 << 2);
                assert_eq!(cpu.fpu.st_regs.map(f64::to_bits), numbers.map(f64::to_bits));
                for i in 0..16 {
                    assert_eq!(cpu.ymm_regs[i], [u128::MAX - i as u128, 29]);
                }
            });
            for bad in [24, 32] {
                let mut damaged = buf;
                damaged[bad] ^= 1;
                damaged[160] ^= 1;
                damaged[0] ^= 1;
                assert!(write(addr, &damaged));
                run(4128, addr, 4);
                STATE.with_borrow(|s| {
                    assert_eq!(s.vm.cpu.ymm_regs[0][0], u128::MAX);
                    assert_eq!(s.vm.cpu.fpu.control_word, 0x037f);
                });
            }
            assert!(write(addr, &[0x4a; 512]));
            assert!(seal(12288, 4096, 1));
            run(4096, addr, 4);
            assert!(read(addr, &mut buf));
            assert_eq!(buf, [0x4a; 512]);
        }
    }
    reset();
}

#[test]
fn movmask_zero_extends_each_sign_pattern_without_fp_arithmetic() {
    use remu64::Flags;
    for cached in [false, true] {
        for width in [32, 64] {
            reset();
            if cached {
                enable_cache();
            }
            assert!(guest_map(4096, 4096));
            // xmm6 -> ecx, or xmm14 -> r9d. End at the private ABI gate.
            let (bytes, from, to): (&[u8], usize, usize) = if width == 32 {
                (&[0x0f, 0x50, 0xce, 0xff, 0xe6], 6, 1)
            } else {
                (&[0x66, 0x45, 0x0f, 0x50, 0xce, 0xff, 0xe6], 14, 9)
            };
            assert!(write(4096, bytes));
            assert!(seal(4096, 4096, 5));
            let flags = Flags::DF | Flags::PF | Flags::CF | Flags::OF;
            for bits in 0..(1u64 << (128 / width)) {
                let mut source = 0u128;
                for lane in 0..128 / width {
                    let magnitude = if lane % 2 == 0 {
                        0
                    } else {
                        (1u128 << (width - 1)) - 1
                    };
                    let sign = u128::from((bits >> lane) & 1) << (width - 1);
                    source |= (sign | magnitude) << (lane * width);
                }
                STATE.with_borrow_mut(|s| {
                    s.vm.cpu.ymm_regs[from] = [source, 59];
                    s.vm.cpu.rflags = flags;
                });
                set_reg(6, CALLS);
                set_reg(to, u64::MAX);
                set_reg(16, 4096);
                assert_eq!(resume(), 2, "{}", error());
                assert_eq!(reg(to), bits);
                STATE.with_borrow(|s| {
                    assert_eq!(s.vm.cpu.ymm_regs[from], [source, 59]);
                    assert_eq!(s.vm.cpu.rflags.bits(), flags.bits());
                });
            }
        }
    }
    reset();
}

#[test]
fn scalar_comparisons_preserve_double_precision_and_unrelated_flags() {
    use remu64::Flags;
    let mask = Flags::CF | Flags::PF | Flags::ZF | Flags::AF | Flags::OF | Flags::SF;
    for opcode in [0x2e, 0x2f] {
        for src in [0xc1, 0x07] {
            reset();
            if src == 0x07 {
                enable_cache();
            }
            assert_eq!(memory_budget(), (HEAP_LIMIT, HEAP_LIMIT));
            assert!(guest_map(4096, 4096));
            assert!(guest_map(8192, 4096));
            assert_eq!(memory_budget(), (HEAP_LIMIT, HEAP_LIMIT - 8192));
            assert!(write(4096, &[0x66, 0x0f, opcode, src, 0xff, 0xe6]));
            assert!(seal(4096, 4096, 5));
            for (a, b, flags) in [
                (1.0f64, 1.0 + f64::EPSILON, Flags::CF),
                (-0., 0., Flags::ZF),
                (0., -f64::INFINITY, Flags::empty()),
                (f64::NAN, 0., Flags::ZF | Flags::CF | Flags::PF),
                (
                    1.,
                    f64::from_bits(0x7ff0000000000001),
                    Flags::ZF | Flags::CF | Flags::PF,
                ),
            ] {
                let x = [u128::from(a.to_bits()), 49];
                let y = [u128::from(b.to_bits()), 91];
                STATE.with_borrow_mut(|s| {
                    s.vm.cpu.ymm_regs[0] = x;
                    s.vm.cpu.ymm_regs[1] = y;
                    s.vm.cpu.rflags = mask | Flags::DF;
                });
                assert!(write(12280, &b.to_le_bytes()));
                set_reg(6, CALLS);
                set_reg(7, 12280);
                set_reg(16, 4096);
                assert_eq!(resume(), 2, "{}", error());
                STATE.with_borrow(|s| {
                    assert_eq!(s.vm.cpu.rflags.bits(), (flags | Flags::DF).bits());
                    assert_eq!(s.vm.cpu.ymm_regs[..2], [x, y]);
                });
            }
            assert!(release_data(8192, 4096));
            assert_eq!(memory_budget(), (HEAP_LIMIT, HEAP_LIMIT - 4096));
        }
    }
    reset();
}

#[test]
fn sqrtsd_preserves_upper_lanes_flags_and_nan_payloads() {
    use remu64::Flags;
    let flags = Flags::CF | Flags::PF | Flags::DF | Flags::OF;
    let upper = 0xabcd_0123_4567_89ab_u128 << 64;
    for cached in [false, true] {
        for src in [0xc1, 0x07] {
            reset();
            if cached {
                enable_cache();
            }
            assert!(guest_map(4096, 4096));
            assert!(guest_map(8192, 4096));
            assert!(write(4096, &[0xf2, 0x0f, 0x51, src, 0xff, 0xe6]));
            assert!(seal(4096, 4096, 5));
            for (input, expected) in [
                (9.0f64.to_bits(), 3.0f64.to_bits()),
                (2.0f64.to_bits(), std::f64::consts::SQRT_2.to_bits()),
                ((-0.0f64).to_bits(), (-0.0f64).to_bits()),
                ((-4.0f64).to_bits(), 0xfff8_0000_0000_0000),
                (f64::INFINITY.to_bits(), f64::INFINITY.to_bits()),
                (0x7ff0_0000_0000_002a, 0x7ff8_0000_0000_002a),
                (0xfff8_0000_0000_0042, 0xfff8_0000_0000_0042),
            ] {
                let reg = if src == 0xc1 { input } else { !input };
                let source = [u128::from(reg), 91];
                STATE.with_borrow_mut(|s| {
                    s.vm.cpu.ymm_regs[0] = [upper | 1, 49];
                    s.vm.cpu.ymm_regs[1] = source;
                    s.vm.cpu.rflags = flags;
                });
                // A memory operand at the page end must read exactly 8 bytes.
                assert!(write(12280, &(!reg).to_le_bytes()));
                set_reg(6, CALLS);
                set_reg(7, 12280);
                set_reg(16, 4096);
                assert_eq!(resume(), 2, "{}", error());
                STATE.with_borrow(|s| {
                    assert_eq!(s.vm.cpu.ymm_regs[0], [upper | u128::from(expected), 49]);
                    assert_eq!(s.vm.cpu.ymm_regs[1], source);
                    assert_eq!(s.vm.cpu.rflags.bits(), flags.bits());
                });
            }
        }
    }
    reset();
}

#[test]
fn double_moves_and_minmax_preserve_payloads_alignment_and_upper_halves() {
    use remu64::Flags;
    let before = 0xabcd_0123_4567_89ab_0987_6543_210f_edcb_u128;
    for memory in [true, false] {
        let run = |prefix: u8, op: u8, a: u128, b: u128, offset: u64, expect: u32| {
            reset();
            if memory {
                enable_cache();
            }
            assert!(guest_map(4096, 4096));
            assert!(guest_map(8192, 4096));
            let src = if memory { 7 } else { 0xc1 };
            assert!(write(4096, &[prefix, 0x0f, op, src, 0xff, 0xe6]));
            assert!(seal(4096, 4096, 5));
            STATE.with_borrow_mut(|s| {
                s.vm.cpu.ymm_regs[0] = [a, before];
                s.vm.cpu.ymm_regs[1] = [b, 0];
                s.vm.cpu.rflags = Flags::ZF | Flags::OF;
            });
            let p = 8192 + offset;
            let bytes = b.to_le_bytes();
            assert!(write(p, if op == 0x12 { &bytes[..8] } else { &bytes }));
            set_reg(6, CALLS);
            set_reg(7, p);
            set_reg(16, 4096);
            assert_eq!(resume(), expect, "{}", error());
            let mut data = [0; 16];
            if op != 0x12 {
                assert!(read(p, &mut data));
            }
            STATE.with_borrow(|s| {
                assert_eq!(s.vm.cpu.ymm_regs[0][1], before);
                assert_eq!(s.vm.cpu.rflags.bits(), (Flags::ZF | Flags::OF).bits());
                (s.vm.cpu.ymm_regs[0][0], u128::from_le_bytes(data))
            })
        };
        let b = before >> 64;
        assert_eq!(run(0xf2, 0x12, 0, b, 4088, 2).0, b | b << 64);
        assert_eq!(run(0x66, 0x28, b, before, 0, 2).0, before);
        assert_eq!(run(0x66, 0x10, b, before, 3, 2).0, before);
        if memory {
            assert_eq!(run(0x66, 0x28, b, before, 1, 4), (b, before));
            assert_eq!(run(0x66, 0x29, b, before, 1, 4), (b, before));
            assert_eq!(run(0x66, 0x29, b, before, 0, 2), (b, b));
            assert_eq!(run(0x66, 0x11, b, before, 1, 2), (b, b));
        }
        for (x, y, min, max) in [
            (1., -1., -1., 1.),
            (2., 3., 2., 3.),
            (0., -0., -0., -0.),
            (-0., 0., 0., 0.),
            (f64::NAN, 4., 4., 4.),
            (2., f64::NAN, f64::NAN, f64::NAN),
        ] {
            let bits = |v: f64| u128::from(v.to_bits());
            for (op, value) in [(0x5d, min), (0x5f, max)] {
                let top = b << 64;
                assert_eq!(
                    run(0xf2, op, top | bits(x), bits(y), 0, 2).0,
                    top | bits(value)
                );
            }
        }
    }
    reset();
}

#[test]
fn call_reads_the_indirect_target_before_pushing_the_return_address() {
    for cached in [false, true] {
        for offset in [-8_i32, 0, 128, 152, 4096] {
            reset();
            let mut code = vec![0xff, 0x94, 0x24];
            code.extend(offset.to_le_bytes());
            assert!(guest_map(4096, 4096));
            assert!(write(4096, &code));
            assert!(seal(4096, 4096, 5));
            assert!(guest_map(8192, 4096));
            if cached {
                enable_cache();
            }
            let sp = 0x2800u64;
            let ok = offset != 4096;
            if ok {
                assert!(write(
                    sp.wrapping_add_signed(offset as i64),
                    &CALLS.to_le_bytes()
                ));
            }
            for _ in 0..2 {
                if offset == -8 {
                    assert!(write(sp - 8, &CALLS.to_le_bytes()));
                }
                set_reg(4, sp);
                set_reg(16, 4096);
                assert_eq!(resume(), if ok { 2 } else { 4 }, "{}", error());
                assert_eq!(reg(4), if ok { sp - 8 } else { sp });
                let mut slot = [0; 8];
                assert!(read(sp - 8, &mut slot));
                assert_eq!(u64::from_le_bytes(slot), if ok { 4103 } else { 0 });
            }
        }
    }
    reset();
}

#[test]
fn short_sign_extensions_write_only_the_specified_register_width() {
    for cached in [false, true] {
        for cbw in [false, true] {
            reset();
            if cached {
                enable_cache();
            }
            assert!(guest_map(4096, 4096));
            assert!(write(
                4096,
                if cbw {
                    &[0x66, 0x98, 0xff, 0xe6]
                } else {
                    &[0x98, 0xff, 0xe6]
                }
            ));
            assert!(seal(4096, 4096, 5));
            for low in [0, 1, 0x7f, 0x80, 0xff, 0x7fff, 0x8000, 0x8001, 0xffff] {
                let input = 0xffff_0012_3344_0000_u64 | low;
                set_reg(0, input);
                set_reg(6, CALLS);
                set_reg(16, 4096);
                assert_eq!(resume(), 2, "{}", error());
                let expected = if cbw {
                    (input & !0xff00) | if low & 0x80 != 0 { 0xff00 } else { 0 }
                } else {
                    low | if low & 0x8000 != 0 { 0xffff0000 } else { 0 }
                };
                assert_eq!(reg(0), expected);
            }
        }
    }
    reset();
}
