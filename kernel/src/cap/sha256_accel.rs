//! SHA-256 and HMAC-SHA256 with the CPU's SHA-2 instructions where present.
//!
//! The digest and the MAC are the standard ones: every result equals the
//! `sha2`/`hmac` crates' result for the same bytes, and a CPU without the
//! instructions runs those crates. Nothing here holds a secret beyond the
//! keyed state its caller stores; resource lookup and policy stay with callers.

use hmac::{Hmac, Mac};
use sha2::Digest;

#[cfg(target_arch = "aarch64")]
mod hw {
    use core::arch::aarch64::{
        vaddq_u32, vld1q_u8, vld1q_u32, vreinterpretq_u32_u8, vrev32q_u8, vsha256h2q_u32,
        vsha256hq_u32, vsha256su0q_u32, vsha256su1q_u32, vst1q_u32,
    };

    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4,
        0xab1c5ed5, 0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe,
        0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f,
        0x4a7484aa, 0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7,
        0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967, 0x27b70a85, 0x2e1b2138, 0x4d2c6dfc,
        0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b,
        0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070, 0x19a4c116,
        0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
        0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7,
        0xc67178f2,
    ];

    pub(super) const INITIAL: [u32; 8] = [
        0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab,
        0x5be0cd19,
    ];

    /// Whether this CPU implements the SHA-256 instructions.
    #[inline]
    pub(super) fn available() -> bool {
        #[cfg(target_os = "none")]
        {
            use core::sync::atomic::{AtomicU8, Ordering};
            static STATE: AtomicU8 = AtomicU8::new(0);
            match STATE.load(Ordering::Relaxed) {
                1 => true,
                2 => false,
                _ => {
                    let isar0: u64;
                    // ID_AA64ISAR0_EL1.SHA2 (bits 15:12) is nonzero when
                    // SHA256H, SHA256H2, SHA256SU0 and SHA256SU1 exist.
                    unsafe {
                        core::arch::asm!(
                            "mrs {}, ID_AA64ISAR0_EL1",
                            out(reg) isar0,
                            options(nomem, nostack, preserves_flags)
                        );
                    }
                    let present = (isar0 >> 12) & 0xf != 0;
                    STATE.store(if present { 1 } else { 2 }, Ordering::Relaxed);
                    present
                }
            }
        }
        #[cfg(not(target_os = "none"))]
        {
            cfg!(target_feature = "sha2")
        }
    }

    /// Compress whole 64-byte blocks. The caller checked `available()`.
    #[target_feature(enable = "sha2")]
    pub(super) unsafe fn compress(state: &mut [u32; 8], blocks: &[u8]) {
        debug_assert!(blocks.len() % 64 == 0);
        unsafe {
            let mut abcd = vld1q_u32(state.as_ptr());
            let mut efgh = vld1q_u32(state.as_ptr().add(4));
            for block in blocks.chunks_exact(64) {
                let abcd_start = abcd;
                let efgh_start = efgh;
                let p = block.as_ptr();
                let mut w = [
                    vreinterpretq_u32_u8(vrev32q_u8(vld1q_u8(p))),
                    vreinterpretq_u32_u8(vrev32q_u8(vld1q_u8(p.add(16)))),
                    vreinterpretq_u32_u8(vrev32q_u8(vld1q_u8(p.add(32)))),
                    vreinterpretq_u32_u8(vrev32q_u8(vld1q_u8(p.add(48)))),
                ];
                for group in 0..16 {
                    let current = w[group % 4];
                    let sum = vaddq_u32(current, vld1q_u32(K.as_ptr().add(group * 4)));
                    let previous = abcd;
                    abcd = vsha256hq_u32(previous, efgh, sum);
                    efgh = vsha256h2q_u32(efgh, previous, sum);
                    if group < 12 {
                        // Words 16.. of the schedule replace the four just used.
                        w[group % 4] = vsha256su1q_u32(
                            vsha256su0q_u32(current, w[(group + 1) % 4]),
                            w[(group + 2) % 4],
                            w[(group + 3) % 4],
                        );
                    }
                }
                abcd = vaddq_u32(abcd, abcd_start);
                efgh = vaddq_u32(efgh, efgh_start);
            }
            vst1q_u32(state.as_mut_ptr(), abcd);
            vst1q_u32(state.as_mut_ptr().add(4), efgh);
        }
    }

    /// Streaming state over the instruction-backed compression.
    #[derive(Clone, Copy)]
    pub(super) struct State {
        pub(super) words: [u32; 8],
        pub(super) absorbed: u64,
        buffer: [u8; 64],
        buffered: usize,
    }

    impl State {
        pub(super) const fn new() -> Self {
            Self::resume(INITIAL, 0)
        }

        /// Continue after `absorbed` bytes (a multiple of 64) produced `words`.
        pub(super) const fn resume(words: [u32; 8], absorbed: u64) -> Self {
            Self {
                words,
                absorbed,
                buffer: [0; 64],
                buffered: 0,
            }
        }

        pub(super) fn update(&mut self, mut bytes: &[u8]) {
            self.absorbed = self.absorbed.wrapping_add(bytes.len() as u64);
            if self.buffered != 0 {
                let take = (64 - self.buffered).min(bytes.len());
                self.buffer[self.buffered..self.buffered + take].copy_from_slice(&bytes[..take]);
                self.buffered += take;
                bytes = &bytes[take..];
                if self.buffered < 64 {
                    return;
                }
                unsafe { compress(&mut self.words, &self.buffer) };
                self.buffered = 0;
            }
            let whole = bytes.len() & !63;
            if whole != 0 {
                unsafe { compress(&mut self.words, &bytes[..whole]) };
            }
            let rest = &bytes[whole..];
            self.buffer[..rest.len()].copy_from_slice(rest);
            self.buffered = rest.len();
        }

        pub(super) fn finish(mut self) -> [u8; 32] {
            let bits = self.absorbed.wrapping_mul(8);
            let mut tail = [0u8; 128];
            tail[..self.buffered].copy_from_slice(&self.buffer[..self.buffered]);
            tail[self.buffered] = 0x80;
            let len = if self.buffered < 56 { 64 } else { 128 };
            tail[len - 8..len].copy_from_slice(&bits.to_be_bytes());
            unsafe { compress(&mut self.words, &tail[..len]) };
            let mut out = [0u8; 32];
            for (chunk, word) in out.chunks_exact_mut(4).zip(self.words) {
                chunk.copy_from_slice(&word.to_be_bytes());
            }
            out
        }
    }
}

/// SHA-256 of `bytes`.
#[cfg_attr(not(target_arch = "aarch64"), allow(dead_code))]
pub(crate) fn digest(bytes: &[u8]) -> [u8; 32] {
    #[cfg(target_arch = "aarch64")]
    if hw::available() {
        let mut state = hw::State::new();
        state.update(bytes);
        return state.finish();
    }
    sha2::Sha256::digest(bytes).into()
}

/// Streaming SHA-256 with the method names of the `sha2` hasher it replaces.
#[derive(Clone)]
pub(crate) struct Sha256(HashState);

#[derive(Clone)]
enum HashState {
    #[cfg(target_arch = "aarch64")]
    Instructions(hw::State),
    Portable(sha2::Sha256),
}

#[cfg_attr(not(target_arch = "aarch64"), allow(dead_code))]
impl Sha256 {
    pub(crate) fn new() -> Self {
        #[cfg(target_arch = "aarch64")]
        if hw::available() {
            return Self(HashState::Instructions(hw::State::new()));
        }
        Self(HashState::Portable(<sha2::Sha256 as Digest>::new()))
    }

    pub(crate) fn update(&mut self, bytes: impl AsRef<[u8]>) {
        match &mut self.0 {
            #[cfg(target_arch = "aarch64")]
            HashState::Instructions(state) => state.update(bytes.as_ref()),
            HashState::Portable(hasher) => Digest::update(hasher, bytes.as_ref()),
        }
    }

    pub(crate) fn finalize(self) -> [u8; 32] {
        match self.0 {
            #[cfg(target_arch = "aarch64")]
            HashState::Instructions(state) => state.finish(),
            HashState::Portable(hasher) => hasher.finalize().into(),
        }
    }

    pub(crate) fn digest(bytes: impl AsRef<[u8]>) -> [u8; 32] {
        digest(bytes.as_ref())
    }
}

/// One HMAC-SHA256 key, prepared once. Each MAC then costs the message's own
/// blocks and one outer block instead of repeating the two key blocks.
#[derive(Clone)]
pub(crate) struct HmacSha256Key(KeyState);

#[derive(Clone)]
enum KeyState {
    #[cfg(target_arch = "aarch64")]
    Instructions {
        inner: [u32; 8],
        outer: [u32; 8],
    },
    Portable(Hmac<sha2::Sha256>),
}

impl HmacSha256Key {
    /// `key` is at most one block long, which every caller's 32-byte key is.
    pub(crate) fn new(key: &[u8; 32]) -> Self {
        #[cfg(target_arch = "aarch64")]
        if hw::available() {
            let mut inner_block = [0x36u8; 64];
            let mut outer_block = [0x5cu8; 64];
            for (index, byte) in key.iter().enumerate() {
                inner_block[index] ^= byte;
                outer_block[index] ^= byte;
            }
            let mut inner = hw::INITIAL;
            let mut outer = hw::INITIAL;
            unsafe {
                hw::compress(&mut inner, &inner_block);
                hw::compress(&mut outer, &outer_block);
            }
            return Self(KeyState::Instructions { inner, outer });
        }
        Self(KeyState::Portable(
            Hmac::<sha2::Sha256>::new_from_slice(key).expect("HMAC-SHA256 accepts fixed key"),
        ))
    }

    /// HMAC-SHA256 of the concatenation of `parts`.
    pub(crate) fn mac(&self, parts: &[&[u8]]) -> [u8; 32] {
        match &self.0 {
            #[cfg(target_arch = "aarch64")]
            KeyState::Instructions { inner, outer } => {
                let mut state = hw::State::resume(*inner, 64);
                for part in parts {
                    state.update(part);
                }
                let inner_digest = state.finish();
                let mut state = hw::State::resume(*outer, 64);
                state.update(&inner_digest);
                state.finish()
            }
            KeyState::Portable(keyed) => {
                let mut mac = keyed.clone();
                for part in parts {
                    mac.update(part);
                }
                mac.finalize().into_bytes().into()
            }
        }
    }
}
