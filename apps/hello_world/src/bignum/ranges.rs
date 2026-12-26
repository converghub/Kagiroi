//! Checked non-overlapping caller for the fixed AWS subroutine and the Rust comparator.
use core::ops::Range;
type Add = unsafe extern "C" fn(u64, *mut u64, u64, *const u64, u64, *const u64) -> u64;

#[cfg(target_arch = "aarch64")]
unsafe extern "C" {
    pub(super) fn bignum_add(
        p: u64,
        z: *mut u64,
        m: u64,
        x: *const u64,
        n: u64,
        y: *const u64,
    ) -> u64;
}

/// The output may have fewer limbs than either input. Carry is computed
/// after truncating each input to that output length.
#[unsafe(no_mangle)]
#[inline(never)]
pub(super) unsafe extern "C" fn kagiroi_bignum_add_rust(
    p: u64,
    z: *mut u64,
    m: u64,
    x: *const u64,
    n: u64,
    y: *const u64,
) -> u64 {
    let mut carry = 0u64;
    for i in 0..p as usize {
        let a = if i < m as usize {
            unsafe { *x.add(i) }
        } else {
            0
        };
        let b = if i < n as usize {
            unsafe { *y.add(i) }
        } else {
            0
        };
        let sum = u128::from(a) + u128::from(b) + u128::from(carry);
        unsafe {
            *z.add(i) = sum as u64;
        }
        carry = (sum >> 64) as u64;
    }
    carry
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Error {
    Bounds,
    Overlap,
}
#[derive(Clone, Copy)]
pub(super) enum Version {
    Rust,
    Aws,
}
impl Version {
    pub(super) fn function(self) -> Add {
        match self {
            Self::Rust => kagiroi_bignum_add_rust,
            #[cfg(target_arch = "aarch64")]
            Self::Aws => bignum_add,
            #[cfg(not(target_arch = "aarch64"))]
            Self::Aws => unreachable!("upstream object requires AArch64"),
        }
    }
}

pub(super) struct Operands<'a> {
    arena: &'a mut [u64],
    z: Range<usize>,
    x: Range<usize>,
    y: Range<usize>,
}
impl<'a> Operands<'a> {
    pub(super) fn new(
        arena: &'a mut [u64],
        z: Range<usize>,
        x: Range<usize>,
        y: Range<usize>,
    ) -> Result<Self, Error> {
        for r in [&z, &x, &y] {
            if r.start > r.end
                || r.end > arena.len()
                || r.end.checked_mul(core::mem::size_of::<u64>()).is_none()
                || u64::try_from(r.len()).is_err()
            {
                return Err(Error::Bounds);
            }
        }
        for input in [&x, &y] {
            if !z.is_empty() && !input.is_empty() && z.start < input.end && input.start < z.end {
                return Err(Error::Overlap);
            }
        }
        Ok(Self { arena, z, x, y })
    }
    pub(super) fn repeated(&mut self, version: Version, iterations: u32) {
        let f = core::hint::black_box(version.function());
        let base = self.arena.as_mut_ptr();
        let (z, x, y) = unsafe {
            (
                base.add(self.z.start),
                base.add(self.x.start),
                base.add(self.y.start),
            )
        };
        let (p, m, n) = (
            self.z.len() as u64,
            self.x.len() as u64,
            self.y.len() as u64,
        );
        for _ in 0..iterations {
            core::hint::black_box(unsafe { f(p, z, m, x, n, y) });
        }
    }
    #[inline]
    pub(super) fn run(&mut self, version: Version) -> u64 {
        // Each operand belongs to this allocation. A zero-length operand may
        // point one past it. In-place and partial overlap were rejected without
        // constructing overlapping Rust references. Inputs may share storage.
        let base = self.arena.as_mut_ptr();
        unsafe {
            core::hint::black_box(version.function())(
                self.z.len() as u64,
                base.add(self.z.start),
                self.x.len() as u64,
                base.add(self.x.start),
                self.y.len() as u64,
                base.add(self.y.start),
            )
        }
    }
}
