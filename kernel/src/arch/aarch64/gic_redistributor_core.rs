//! Bounded QEMU-virt redistributor selection and local bring-up mechanism.
//! No CPU-index fallback: affinity comes from raw MPIDR_EL1 and GICR_TYPER.

pub(super) const CTLR: usize = 0;
pub(super) const WAKER: usize = 0x14;
pub(super) const SGI: usize = 0x10000;
pub(super) const GROUP: usize = SGI + 0x80;
pub(super) const ENABLE: usize = SGI + 0x100;
const DISABLE: usize = SGI + 0x180;
pub(super) const PENDING: usize = SGI + 0x200;
const PRIORITY: usize = SGI + 0x400;
const CONFIG: usize = SGI + 0xc04;
const GROUP_MOD: usize = SGI + 0xd00;
const FRAME_SIZE: usize = 0x20000;
const LAST: u64 = 1 << 4;
const VLPIS: u64 = 1 << 1;
const POLLS: usize = 1000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Error {
    Bounds,
    UnsupportedLayout,
    MissingLast,
    MissingAffinity,
    DuplicateAffinity,
    InvalidIntid,
    WakeTimeout,
    WritePendingTimeout,
    Readback,
}

pub(super) fn affinity(mpidr: u64) -> u32 {
    (((mpidr >> 8) & 0xff00_0000) | (mpidr & 0x00ff_ffff)) as u32
}

#[derive(Debug, PartialEq, Eq)]
pub(super) struct Redistributor {
    base: usize,
    typer: u64,
}

impl Redistributor {
    pub(super) fn base(&self) -> usize {
        self.base
    }
    pub(super) fn typer(&self) -> u64 {
        self.typer
    }
    pub(super) fn sgi_base(&self) -> usize {
        self.base + SGI
    }
}

pub(super) fn select(
    base: usize,
    len: usize,
    mpidr: u64,
    mut read_typer: impl FnMut(usize) -> u64,
) -> Result<Redistributor, Error> {
    let end = base.checked_add(len).ok_or(Error::Bounds)?;
    if base & 0xffff != 0 || len < FRAME_SIZE {
        return Err(Error::Bounds);
    }
    let mut address = base;
    let mut found = None;
    loop {
        if address.checked_add(FRAME_SIZE).ok_or(Error::Bounds)? > end {
            return Err(Error::MissingLast);
        }
        let typer = read_typer(address);
        // Extended PPI layouts are outside this platform's 32-local-INTID contract.
        if (typer >> 27) & 0x1f != 0 {
            return Err(Error::UnsupportedLayout);
        }
        let stride = if typer & VLPIS != 0 {
            FRAME_SIZE * 2
        } else {
            FRAME_SIZE
        };
        let next = address.checked_add(stride).ok_or(Error::Bounds)?;
        if next > end {
            return Err(Error::Bounds);
        }
        if (typer >> 32) as u32 == affinity(mpidr) {
            if found.is_some() {
                return Err(Error::DuplicateAffinity);
            }
            found = Some(Redistributor {
                base: address,
                typer,
            });
        }
        if typer & LAST != 0 {
            return found.ok_or(Error::MissingAffinity);
        }
        address = next;
    }
}

pub(super) trait Registers {
    fn read(&mut self, address: usize) -> u32;
    fn write(&mut self, address: usize, value: u32);
    fn write_byte(&mut self, address: usize, value: u8);
    fn barrier(&mut self);
}

fn wait_clear(io: &mut impl Registers, address: usize, mask: u32) -> bool {
    for _ in 0..POLLS {
        if io.read(address) & mask == 0 {
            return true;
        }
        core::hint::spin_loop();
    }
    false
}

pub(super) fn local_mask(intid: u32) -> Result<u32, Error> {
    if intid < 32 {
        Ok(1u32 << intid)
    } else {
        Err(Error::InvalidIntid)
    }
}

pub(super) fn initialize(
    frame: &Redistributor,
    io: &mut impl Registers,
    timer: u32,
    sgi: u32,
) -> Result<(), Error> {
    if !(16..32).contains(&timer) || sgi >= 16 {
        return Err(Error::InvalidIntid);
    }
    let base = frame.base;
    let mask = local_mask(timer)? | local_mask(sgi)?;
    let waker = io.read(base + WAKER);
    io.write(base + WAKER, waker & !(1 << 1));
    io.barrier();
    if !wait_clear(io, base + WAKER, (1 << 1) | (1 << 2)) {
        return Err(Error::WakeTimeout);
    }
    io.write(base + DISABLE, u32::MAX);
    io.barrier();
    if !wait_clear(io, base + CTLR, 1 << 3) {
        return Err(Error::WritePendingTimeout);
    }
    if io.read(base + ENABLE) != 0 {
        return Err(Error::Readback);
    }
    io.write(base + GROUP, u32::MAX);
    io.write(base + GROUP_MOD, 0);
    let shift = (timer - 16) * 2;
    let config = io.read(base + CONFIG) & !(3 << shift);
    io.write(base + CONFIG, config);
    io.write_byte(base + PRIORITY + timer as usize, 0);
    io.write_byte(base + PRIORITY + sgi as usize, 0);
    io.barrier();
    let priority_timer = io.read(base + PRIORITY + (timer as usize & !3));
    let priority_sgi = io.read(base + PRIORITY + (sgi as usize & !3));
    if io.read(base + GROUP) != u32::MAX
        || io.read(base + GROUP_MOD) != 0
        || io.read(base + CONFIG) & (3 << shift) != 0
        || (priority_timer >> ((timer % 4) * 8)) & 0xff != 0
        || (priority_sgi >> ((sgi % 4) * 8)) & 0xff != 0
    {
        return Err(Error::Readback);
    }
    io.write(base + ENABLE, mask);
    io.barrier();
    if !wait_clear(io, base + CTLR, 1 << 3) {
        return Err(Error::WritePendingTimeout);
    }
    if io.read(base + ENABLE) != mask {
        return Err(Error::Readback);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;
    use std::vec::Vec;
    const BASE: usize = 0x80a0000;
    fn choose(ids: &[u32], mpidr: u64) -> Result<Redistributor, Error> {
        select(BASE, ids.len() * FRAME_SIZE, mpidr, |a| {
            let i = (a - BASE) / FRAME_SIZE;
            (u64::from(ids[i]) << 32) | if i + 1 == ids.len() { LAST } else { 0 }
        })
    }
    #[test]
    fn rejects_missing_duplicate_and_missing_last_even_after_match() {
        assert_eq!(choose(&[0, 1], 2), Err(Error::MissingAffinity));
        assert_eq!(choose(&[1, 0, 1], 1), Err(Error::DuplicateAffinity));
        assert_eq!(select(BASE, FRAME_SIZE, 0, |_| 0), Err(Error::MissingLast));
    }
    #[test]
    fn vlpis_stride_and_full_frame_bounds_are_checked() {
        let mut addresses = Vec::new();
        let result = select(BASE, FRAME_SIZE * 3, 3, |a| {
            addresses.push(a);
            if a == BASE { VLPIS } else { (3 << 32) | LAST }
        })
        .unwrap();
        assert_eq!(result.base(), BASE + FRAME_SIZE * 2);
        assert_eq!(addresses, [BASE, BASE + FRAME_SIZE * 2]);
        assert_eq!(
            select(BASE, FRAME_SIZE, 0, |_| VLPIS | LAST),
            Err(Error::Bounds)
        );
        assert_eq!(
            select(usize::MAX & !0xffff, FRAME_SIZE, 0, |_| panic!()),
            Err(Error::Bounds)
        );
        assert_eq!(
            select(BASE + 1, FRAME_SIZE, 0, |_| panic!()),
            Err(Error::Bounds)
        );
        assert_eq!(
            select(BASE, FRAME_SIZE - 1, 0, |_| panic!()),
            Err(Error::Bounds)
        );
        assert_eq!(
            select(BASE, FRAME_SIZE, 0, |_| LAST | (1 << 27)),
            Err(Error::UnsupportedLayout)
        );
    }
    #[derive(Default)]
    struct Fake {
        regs: BTreeMap<usize, u32>,
        writes: Vec<usize>,
        ignore: Option<usize>,
    }
    impl Registers for Fake {
        fn read(&mut self, a: usize) -> u32 {
            *self.regs.get(&a).unwrap_or(&0)
        }
        fn write(&mut self, a: usize, v: u32) {
            self.writes.push(a);
            if self.ignore == Some(a) {
                return;
            }
            if (a - BASE) % FRAME_SIZE == DISABLE {
                let en = a - DISABLE + ENABLE;
                let old = self.read(en);
                self.regs.insert(en, old & !v);
            } else {
                self.regs.insert(a, v);
            }
        }
        fn write_byte(&mut self, a: usize, v: u8) {
            let old = self.read(a & !3);
            let shift = (a & 3) * 8;
            self.write(a & !3, (old & !(0xff << shift)) | (u32::from(v) << shift));
        }
        fn barrier(&mut self) {}
    }
    #[test]
    fn initializes_only_selected_local_frame_with_enable_last() {
        let frame = choose(&[0, 1, 2, 3], 3).unwrap();
        let mut io = Fake::default();
        io.regs.insert(frame.base() + PENDING, 1 << 27);
        initialize(&frame, &mut io, 27, 1).unwrap();
        assert_eq!(frame.typer(), (3 << 32) | LAST);
        assert_eq!(frame.sgi_base(), frame.base() + SGI);
        assert_eq!(io.read(frame.base() + PENDING), 1 << 27);
        assert!(
            io.writes
                .iter()
                .all(|a| *a >= frame.base() && *a < frame.base() + FRAME_SIZE)
        );
        assert_eq!(io.writes.last(), Some(&(frame.base() + ENABLE)));
        assert_eq!(io.read(frame.base() + ENABLE), (1 << 27) | 2);
    }
    #[test]
    fn wake_and_rwp_failure_never_enable() {
        let frame = choose(&[0], 0).unwrap();
        for (offset, value, expected) in [
            (WAKER, 4, Error::WakeTimeout),
            (CTLR, 8, Error::WritePendingTimeout),
        ] {
            let mut io = Fake::default();
            io.regs.insert(BASE + offset, value);
            assert_eq!(initialize(&frame, &mut io, 27, 1), Err(expected));
            assert!(!io.writes.contains(&(BASE + ENABLE)));
        }
    }
    #[test]
    fn failed_configuration_readback_never_enables() {
        let frame = choose(&[0], 0).unwrap();
        let mut io = Fake {
            ignore: Some(BASE + GROUP),
            ..Fake::default()
        };
        assert_eq!(initialize(&frame, &mut io, 27, 1), Err(Error::Readback));
        assert!(!io.writes.contains(&(BASE + ENABLE)));
        io.ignore = Some(BASE + ENABLE);
        assert_eq!(initialize(&frame, &mut io, 27, 1), Err(Error::Readback));
    }
    #[test]
    fn invalid_intids_have_no_writes() {
        let frame = choose(&[0], 0).unwrap();
        let mut io = Fake::default();
        for (timer, sgi) in [(15, 1), (32, 1), (27, 16), (u32::MAX, 1)] {
            assert_eq!(
                initialize(&frame, &mut io, timer, sgi),
                Err(Error::InvalidIntid)
            );
        }
        assert!(io.writes.is_empty());
        assert_eq!(local_mask(31), Ok(1 << 31));
        assert_eq!(local_mask(32), Err(Error::InvalidIntid));
    }
}
