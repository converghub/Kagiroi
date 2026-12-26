//! A cooperative turn between two prelinked AArch64 service executables.
//! Only the linker's two immutable RX entries are callable. No caller address,
//! image name or device authority is accepted from a control request.
use sha2::{Digest, Sha256};

unsafe extern "C" {
    static resident_text_start: u8;
    static resident_text_end: u8;
    fn resident_primary_turn(a: *mut (), b: *mut ()) -> u32;
    fn resident_secondary_turn(a: *mut (), b: *mut ()) -> u32;
}

const FIRST: usize = 0x0300_0000;
const SECOND: usize = 0x0310_0000;
const WIDE_SECOND: usize = 0x0500_0000;
const ROOT_SECOND: usize = 0x0380_0000;

#[inline(always)]
fn second() -> Option<usize> {
    match (resident_secondary_turn as *const () as usize).checked_sub(4096)? {
        base @ (SECOND | WIDE_SECOND | ROOT_SECOND) => Some(base),
        _ => None,
    }
}

/// Observe the position of the code itself, independently of the selector.
#[inline(always)]
pub fn executing() -> u32 {
    let pc: usize;
    // SAFETY: reads only this PC, with no side effects.
    unsafe {
        core::arch::asm!("adr {}, .",out(reg) pc,options(nomem,nostack,preserves_flags));
    }
    let Some(other) = second() else {
        return 0;
    };
    if (FIRST..other).contains(&pc) {
        1
    } else if (other..other + (other - FIRST)).contains(&pc) {
        2
    } else {
        0
    }
}

/// The v1 executable layout has one RX load per image.
pub fn text_digest() -> Option<[u8; 32]> {
    let start = core::ptr::addr_of!(resident_text_start);
    let end = core::ptr::addr_of!(resident_text_end);
    let len = end.addr().checked_sub(start.addr())?;
    let base = match executing() {
        1 => FIRST,
        2 => second()?,
        _ => return None,
    };
    if start.addr() != base || !(4097..=second()? - FIRST).contains(&len) {
        return None;
    }
    // SAFETY: this is the fully initialized RX load of the current
    // executable. The mappings are immutable and retained for its lifetime.
    let bytes = unsafe { core::slice::from_raw_parts(start, len) };
    Some(Sha256::digest(bytes).into())
}

/// Both null arguments designate a side-effect-free entry probe.
pub fn ready() -> bool {
    let nil = core::ptr::null_mut();
    // SAFETY: each entry checks the null pair and returns without dispatch.
    unsafe { resident_primary_turn(nil, nil) == 1 && resident_secondary_turn(nil, nil) == 2 }
}

/// # Safety
/// The arguments must meet the linked service's turn contract. They are
/// valid for this one synchronous call, never retained by either image.
pub unsafe fn invoke(next: bool, a: *mut (), b: *mut ()) -> bool {
    if a.is_null() || b.is_null() {
        return false;
    }
    // SAFETY: the only allowed destinations are validated at link time.
    let seen = unsafe {
        if next {
            resident_secondary_turn(a, b)
        } else {
            resident_primary_turn(a, b)
        }
    };
    seen == 1 + u32::from(next)
}

/// Generate the sole cross-image entry. Both binaries use the same library
/// and ABI. The argument pointers are opaque outside their owning service.
#[macro_export]
macro_rules! resident_entry {
    (primary,$step:path) => { $crate::resident_entry!(@entry 1,$step); };
    (secondary,$step:path) => {
        #[used]
        #[unsafe(no_mangle)]
        #[unsafe(link_section=".rodata.image_id")]
        static RESIDENT_NEXT_IMAGE:u32=2;
        $crate::resident_entry!(@entry 2,$step);
    };
    (@entry $slot:literal,$step:path) => {
        /// # Safety
        /// Called only by the linked service's checked turn dispatcher.
        #[unsafe(no_mangle)]
        #[unsafe(link_section=".text.resident_turn")]
        pub unsafe extern "C" fn resident_turn_v1(a:*mut (),b:*mut ())->u32{
            let seen=$crate::resident::executing();
            if seen!=$slot || a.is_null()!=b.is_null(){return 0;}
            if !a.is_null(){
                // SAFETY: the typed caller passed reborrows of the service's
                // own types. No other turn holds a reference to them.
                unsafe{$step(a,b);}
            }
            seen
        }
    }
}
