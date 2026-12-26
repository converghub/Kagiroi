//! Streaming SHA-256 for services. The kernel's all-CPU EL0 guarantee is
//! checked when the stream is created, before using any optional instruction.
use sha2::{Digest, Sha256};

#[cfg(target_arch = "aarch64")]
#[path = "sha256_aarch64.rs"]
mod aarch64;

#[derive(Clone)]
pub struct Sha256Stream(Backend);

#[derive(Clone)]
enum Backend {
    Software(Sha256),
    #[cfg(target_arch = "aarch64")]
    Arm(ArmStream),
}

impl Sha256Stream {
    pub fn new() -> Self {
        #[cfg(all(target_arch = "aarch64", any(target_os = "none", test)))]
        if hardware_available() {
            // SAFETY: the kernel or host verified user-mode SHA2 support.
            return unsafe { Self::with_arm_sha2() };
        }
        Self(Backend::Software(Sha256::new()))
    }

    /// # Safety
    /// User-mode SHA2 instructions must be available on every CPU on which
    /// this stream or a clone may be used, including after migration.
    #[cfg(target_arch = "aarch64")]
    pub unsafe fn with_arm_sha2() -> Self {
        Self(Backend::Arm(ArmStream {
            state: aarch64::INITIAL,
            buffer: Default::default(),
            length: 0,
        }))
    }

    pub fn update(&mut self, bytes: &[u8]) {
        match &mut self.0 {
            Backend::Software(hash) => hash.update(bytes),
            #[cfg(target_arch = "aarch64")]
            // SAFETY: only the checked constructor creates this variant.
            Backend::Arm(hash) => unsafe { hash.update(bytes) },
        }
    }

    pub fn finalize(self) -> [u8; 32] {
        match self.0 {
            Backend::Software(hash) => hash.finalize().into(),
            #[cfg(target_arch = "aarch64")]
            Backend::Arm(hash) => unsafe { hash.finish() },
        }
    }
}

impl Default for Sha256Stream {
    fn default() -> Self {
        Self::new()
    }
}

pub fn digest_parts(parts: &[&[u8]]) -> [u8; 32] {
    let mut hash = Sha256Stream::new();
    for part in parts {
        hash.update(part);
    }
    hash.finalize()
}
#[cfg(all(target_arch = "aarch64", target_os = "none"))]
fn hardware_available() -> bool {
    kagiroi_rt::aarch64_el0_sha256_available()
}

#[cfg(all(target_arch = "aarch64", not(target_os = "none"), test))]
fn hardware_available() -> bool {
    std::arch::is_aarch64_feature_detected!("sha2")
}

#[cfg(target_arch = "aarch64")]
#[derive(Clone)]
struct ArmStream {
    state: [u32; 8],
    buffer: sha2::digest::block_buffer::EagerBuffer<sha2::digest::consts::U64>,
    length: u64,
}

#[cfg(target_arch = "aarch64")]
impl ArmStream {
    #[target_feature(enable = "sha2")]
    fn update(&mut self, bytes: &[u8]) {
        self.length = self.length.wrapping_add(bytes.len() as u64);
        self.buffer.digest_blocks(bytes, |blocks| {
            // GenericArray<u8, U64> has the same layout as [u8; 64].
            let arrays = unsafe {
                core::slice::from_raw_parts(blocks.as_ptr().cast::<[u8; 64]>(), blocks.len())
            };
            aarch64::compress(&mut self.state, arrays);
        });
    }

    #[target_feature(enable = "sha2")]
    fn finish(mut self) -> [u8; 32] {
        self.buffer
            .len64_padding_be(self.length.wrapping_mul(8), |block| {
                let bytes: &[u8; 64] = block.as_ref();
                aarch64::compress(&mut self.state, core::slice::from_ref(bytes));
            });
        let mut result = [0; 32];
        for (bytes, word) in result.chunks_exact_mut(4).zip(self.state) {
            bytes.copy_from_slice(&word.to_be_bytes());
        }
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn domain_fields_padding_and_unaligned_large_inputs_match_software() {
        let bytes: std::vec::Vec<_> = (0..131_080).map(|i| (i % 253) as u8).collect();
        for size in [0, 1, 55, 56, 63, 64, 65, 119, 120, 127, 128, 4096, 131_072] {
            let input = &bytes[3..3 + size];
            let expected: [u8; 32] = Sha256::digest(input).into();
            for split in [0, size / 2, size] {
                assert_eq!(
                    digest_parts(&[&input[..split], &[], &input[split..]]),
                    expected
                );
            }
        }
    }
}
