//! Fixed, allocation-free Linux AArch64 syscall probe for the S0 guest.

const PAGE_SIZE: usize = 4096;
const NR_MMAP: usize = 222;
const NR_MUNMAP: usize = 215;
const PROT_READ_WRITE: usize = 3;
const MAP_PRIVATE_ANONYMOUS: usize = 0x22;
const EINVAL: i32 = 22;
const MAP_RESULT_INVALID: i32 = 1;
const NOT_ATTEMPTED: i32 = i32::MAX;
const ZERO_FILLED: i32 = 1;
const READ_BACK: i32 = 2;

fn mmap(length: usize) -> isize {
    // Use the Linux syscall without the allocation-backed libOS mmap tracker.
    let result: isize;
    unsafe {
        core::arch::asm!(
            "svc 0",
            in("x8") NR_MMAP,
            inlateout("x0") 0usize => result,
            in("x1") length,
            in("x2") PROT_READ_WRITE,
            in("x3") MAP_PRIVATE_ANONYMOUS,
            in("x4") usize::MAX,
            in("x5") 0usize,
            clobber_abi("C"),
            options(nostack),
        );
    }
    result
}

fn munmap(address: usize) -> i32 {
    let result: isize;
    unsafe {
        core::arch::asm!(
            "svc 0",
            in("x8") NR_MUNMAP,
            inlateout("x0") address => result,
            in("x1") PAGE_SIZE,
            clobber_abi("C"),
            options(nostack),
        );
    }
    i32::try_from(result).unwrap_or(MAP_RESULT_INVALID)
}

fn observe_mapping() -> (i32, i32, i32) {
    let address = mmap(PAGE_SIZE);
    if address < 0 {
        return (
            i32::try_from(address).unwrap_or(MAP_RESULT_INVALID),
            0,
            NOT_ATTEMPTED,
        );
    }
    if address == 0 || !(address as usize).is_multiple_of(PAGE_SIZE) {
        return (MAP_RESULT_INVALID, 0, NOT_ATTEMPTED);
    }
    let pointer = core::ptr::without_provenance_mut::<u8>(address as usize);
    // The private anonymous mapping has one writable page. Access the byte
    // through volatile operations so the store/load cannot fold into a constant.
    let (zero, read_back) = unsafe {
        let zero = pointer.read_volatile() == 0;
        pointer.write_volatile(0xa5);
        (zero, pointer.read_volatile() == 0xa5)
    };
    let checks = i32::from(zero) * ZERO_FILLED + i32::from(read_back) * READ_BACK;
    (0, checks, munmap(address as usize))
}

pub(super) fn run() -> i32 {
    let pid = linux_compat::sys_getpid().unwrap_or(0);
    let (map_status, access, unmap_status) = observe_mapping();
    let rejected = mmap(0);
    let rejection = i32::try_from(rejected).unwrap_or(MAP_RESULT_INVALID);
    let mut output = [0; 28];
    output[..8].copy_from_slice(b"K237S0\x01\0");
    for (slot, value) in output[8..].chunks_exact_mut(4).zip([
        pid as i32,
        map_status,
        access,
        unmap_status,
        rejection,
    ]) {
        slot.copy_from_slice(&value.to_le_bytes());
    }
    let write_status = super::write_stdout(&output);
    let probes_ok = pid != 0
        && (map_status, access, unmap_status, rejection)
            == (0, ZERO_FILLED | READ_BACK, 0, -EINVAL);
    if probes_ok { write_status } else { 2 }
}
