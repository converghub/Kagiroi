//! Boot-seeded generator behind getrandom and the own-process random call (661).
//! The seed comes from the firmware-provided /chosen/rng-seed property.
use rfc6979::HmacDrbg;
use sha2::Sha256;
use spin::Mutex;

static GENERATOR: Mutex<Option<HmacDrbg<Sha256>>> = Mutex::new(None);

pub(super) fn initialize(seed: &[u8]) -> bool {
    if seed.len() < 32 || seed.iter().all(|b| *b == 0) {
        return false;
    }
    let mut slot = GENERATOR.lock();
    if slot.is_none() {
        *slot = Some(HmacDrbg::new(seed, &[], b"Kagiroi AArch64 boot entropy v1"));
    }
    true
}

pub(crate) fn fill(output: &mut [u8]) -> bool {
    let mut slot = GENERATOR.lock();
    let Some(generator) = slot.as_mut() else {
        return false;
    };
    generator.fill_bytes(output);
    true
}

/// No address-space selector is accepted. Only the calling task's writable
/// buffer is admitted by the user-copy primitive, after releasing the DRBG.
pub(crate) fn native_random_bytes(dst: u64, len: usize, reserved: [usize; 4]) -> isize {
    let Some(len) = abi::syscall::random_bytes_len_v1(len, reserved) else {
        return -abi::errno::EINVAL;
    };
    let mut sample = [0; abi::syscall::RANDOM_BYTES_MAX_V1];
    let output = &mut sample[..len];
    if !fill(output) {
        return -abi::errno::ENODEV;
    }
    let copied = super::usermode::copy::copy_bytes_to_user_quiescent_diagnostic(dst, output);
    for byte in output {
        unsafe {
            core::ptr::write_volatile(byte, 0);
        }
    }
    if copied.is_ok() {
        len as isize
    } else {
        -abi::errno::EFAULT
    }
}
