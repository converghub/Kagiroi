//! Bounded split queues. The device receives addresses
//! solely for these dedicated, permanently pinned kernel pages.
use core::{arch::asm, cell::UnsafeCell, ptr};
pub(super) const N: usize = 8;
pub(super) const BUFFER: usize = 1024;
#[derive(Clone, Copy)]
#[repr(C)]
struct Desc {
    address: u64,
    length: u32,
    flags: u16,
    next: u16,
}
#[repr(C, align(64))]
struct Descriptors([Desc; N]);
#[repr(C, align(64))]
struct Available {
    flags: u16,
    index: u16,
    ring: [u16; N],
    used_event: u16,
}
#[repr(C, align(64))]
struct Used {
    flags: u16,
    index: u16,
    ring: [[u32; 2]; N],
    avail_event: u16,
}
#[repr(C, align(64))]
struct Bytes([u8; BUFFER]);
#[repr(C, align(4096))]
struct Memory {
    desc: Descriptors,
    avail: Available,
    used: Used,
    data: [Bytes; N],
}
impl Memory {
    const fn new() -> Self {
        Self {
            desc: Descriptors(
                [Desc {
                    address: 0,
                    length: 0,
                    flags: 0,
                    next: 0,
                }; N],
            ),
            avail: Available {
                flags: 0,
                index: 0,
                ring: [0; N],
                used_event: 0,
            },
            used: Used {
                flags: 0,
                index: 0,
                ring: [[0; 2]; N],
                avail_event: 0,
            },
            data: [const { Bytes([0; BUFFER]) }; N],
        }
    }
}
struct Arena(UnsafeCell<[Memory; 4]>);
// The controller mutex serializes CPU access. Only the corresponding used ring
// and writable receive buffers are changed by the explicitly selected device.
unsafe impl Sync for Arena {}
static ARENA: Arena = Arena(UnsafeCell::new([const { Memory::new() }; 4]));
const BASE: u64 = 0x0a00_0000 + 6 * 0x200;
pub(super) fn mmio(offset: u64) -> u32 {
    unsafe { ptr::read_volatile(crate::arch::aarch64::phys_to_virt(BASE + offset).cast()) }
}
pub(super) fn set(offset: u64, value: u32) {
    unsafe {
        ptr::write_volatile(
            crate::arch::aarch64::phys_to_virt(BASE + offset).cast(),
            value,
        )
    }
}
pub(super) fn map() -> bool {
    unsafe { crate::arch::aarch64::map_device_block_2m(BASE) }
}
fn phys(p: *const u8) -> u64 {
    crate::arch::aarch64::entry::kernel_virt_to_phys(p as u64)
}
fn clean(p: *const u8, n: usize) {
    if n == 0 {
        return;
    }
    let mut a = p.addr() & !63;
    let end = p.addr() + n;
    while a < end {
        unsafe { asm!("dc cvac, {}",in(reg)a,options(nostack)) };
        a += 64;
    }
    unsafe { asm!("dsb osh", options(nostack)) }
}
fn invalidate(p: *const u8, n: usize) {
    if n == 0 {
        return;
    }
    let mut a = p.addr() & !63;
    let end = p.addr() + n;
    while a < end {
        unsafe { asm!("dc ivac, {}",in(reg)a,options(nostack)) };
        a += 64;
    }
    unsafe { asm!("dsb osh", options(nostack)) }
}
pub(super) struct Queue {
    number: u16,
    published: u16,
    consumed: u16,
    busy: u16,
    written_by_device: bool,
}
impl Queue {
    pub const fn new(n: u16) -> Self {
        Self {
            number: n,
            published: 0,
            consumed: 0,
            busy: 0,
            written_by_device: n % 2 == 0,
        }
    }
    fn mem(&self) -> *mut Memory {
        unsafe {
            ARENA
                .0
                .get()
                .cast::<Memory>()
                .add(usize::from(self.number - 2))
        }
    }
    pub fn configure(&self) -> bool {
        set(0x30, self.number as u32);
        if mmio(0x34) < N as u32 || mmio(0x44) != 0 {
            return false;
        }
        let m = self.mem();
        // This arena has no process mappings and is configured once per boot.
        clean(m.cast(), core::mem::size_of::<Memory>());
        let areas = unsafe {
            [
                (0x80, core::ptr::addr_of!((*m).desc).cast()),
                (0x90, core::ptr::addr_of!((*m).avail).cast()),
                (0xa0, core::ptr::addr_of!((*m).used).cast()),
            ]
        };
        set(0x38, N as u32);
        for (reg, ptr) in areas {
            let addr = phys(ptr);
            set(reg, addr as u32);
            set(reg + 4, (addr >> 32) as u32);
        }
        set(0x44, 1);
        mmio(0x44) == 1
    }
    pub fn idle(&self) -> bool {
        self.busy == 0
    }
    pub fn submit(&mut self, data: &[u8]) -> Result<(), ()> {
        let id = (!self.busy).trailing_zeros() as usize;
        if id >= N || data.len() > BUFFER || self.written_by_device && !data.is_empty() {
            return Err(());
        }
        let m = self.mem();
        unsafe {
            let buf = core::ptr::addr_of_mut!((*m).data[id as usize].0).cast::<u8>();
            let length = if self.written_by_device {
                BUFFER
            } else {
                ptr::copy_nonoverlapping(data.as_ptr(), buf, data.len());
                clean(buf, data.len());
                data.len()
            };
            ptr::write_volatile(
                core::ptr::addr_of_mut!((*m).desc.0[id]),
                Desc {
                    address: phys(buf),
                    length: length as u32,
                    flags: if self.written_by_device { 2 } else { 0 },
                    next: 0,
                },
            );
            clean(
                core::ptr::addr_of!((*m).desc).cast(),
                core::mem::size_of::<Descriptors>(),
            );
            ptr::write_volatile(
                core::ptr::addr_of_mut!((*m).avail.ring[usize::from(self.published) % N]),
                id as u16,
            );
            self.published = self.published.wrapping_add(1);
            ptr::write_volatile(core::ptr::addr_of_mut!((*m).avail.index), self.published);
            clean(
                core::ptr::addr_of!((*m).avail).cast(),
                core::mem::size_of::<Available>(),
            );
        }
        self.busy |= 1 << id;
        set(0x50, self.number as u32);
        Ok(())
    }
    pub fn take(&mut self, out: &mut [u8; BUFFER]) -> Result<Option<usize>, ()> {
        if self.busy == 0 {
            return Ok(None);
        }
        let m = self.mem();
        unsafe {
            invalidate(
                core::ptr::addr_of!((*m).used).cast(),
                core::mem::size_of::<Used>(),
            );
            let used = ptr::read_volatile(core::ptr::addr_of!((*m).used.index));
            if used == self.consumed {
                return Ok(None);
            }
            if u32::from(used.wrapping_sub(self.consumed)) > self.busy.count_ones() {
                return Err(());
            }
            let [id, len] = ptr::read_volatile(core::ptr::addr_of!(
                (*m).used.ring[usize::from(self.consumed) % N]
            ));
            if id >= N as u32
                || self.busy & (1 << id) == 0
                || len as usize > BUFFER
                || !self.written_by_device && len != 0
            {
                return Err(());
            }
            let n = len as usize;
            if self.written_by_device {
                let p = core::ptr::addr_of!((*m).data[id as usize].0).cast::<u8>();
                invalidate(p, n);
                ptr::copy_nonoverlapping(p, out.as_mut_ptr(), n);
            }
            self.consumed = self.consumed.wrapping_add(1);
            self.busy &= !(1 << id);
            Ok(Some(n))
        }
    }
}
