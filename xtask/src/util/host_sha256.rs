use anyhow::Result;
#[cfg(target_os = "macos")]
use anyhow::bail;

#[cfg(not(target_os = "macos"))]
use sha2::{Digest as _, Sha256};

/// Host-only streaming SHA-256 used for large exact-custody artifacts.
///
/// Kagiroi's workspace intentionally forces the portable `sha2` backend for
/// no_std consumers.  On macOS that feature is unified into `xtask` too, so a
/// debug `xtask` otherwise hashes multi-GiB custody inputs in unoptimised
/// software.  CommonCrypto keeps the SHA-256 algorithm and failure semantics
/// unchanged while using the host implementation.  There is deliberately no
/// fallback after a CommonCrypto failure.
#[cfg(target_os = "macos")]
#[derive(Clone)]
pub(crate) struct HostSha256 {
    context: CcSha256Context,
    contract: &'static str,
}

#[cfg(target_os = "macos")]
#[repr(C)]
#[derive(Clone)]
struct CcSha256Context {
    count: [u32; 2],
    hash: [u32; 8],
    wbuf: [u32; 16],
}

#[cfg(target_os = "macos")]
#[link(name = "System")]
unsafe extern "C" {
    fn CC_SHA256_Init(context: *mut CcSha256Context) -> i32;
    fn CC_SHA256_Update(
        context: *mut CcSha256Context,
        data: *const std::ffi::c_void,
        len: u32,
    ) -> i32;
    fn CC_SHA256_Final(output: *mut u8, context: *mut CcSha256Context) -> i32;
}

#[cfg(target_os = "macos")]
impl HostSha256 {
    pub(crate) fn new(contract: &'static str) -> Result<Self> {
        let mut context = std::mem::MaybeUninit::<CcSha256Context>::zeroed();
        if unsafe { CC_SHA256_Init(context.as_mut_ptr()) } != 1 {
            bail!("{contract}_HOST_SHA256_INIT_FAILED");
        }
        Ok(Self {
            context: unsafe { context.assume_init() },
            contract,
        })
    }

    pub(crate) fn update(&mut self, mut bytes: &[u8]) -> Result<()> {
        while !bytes.is_empty() {
            let take = bytes.len().min(u32::MAX as usize);
            if unsafe {
                CC_SHA256_Update(
                    &mut self.context,
                    bytes.as_ptr().cast::<std::ffi::c_void>(),
                    take as u32,
                )
            } != 1
            {
                bail!("{}_HOST_SHA256_UPDATE_FAILED", self.contract);
            }
            bytes = &bytes[take..];
        }
        Ok(())
    }

    pub(crate) fn finalize(mut self) -> Result<[u8; 32]> {
        let mut output = [0u8; 32];
        if unsafe { CC_SHA256_Final(output.as_mut_ptr(), &mut self.context) } != 1 {
            bail!("{}_HOST_SHA256_FINAL_FAILED", self.contract);
        }
        Ok(output)
    }
}

#[cfg(not(target_os = "macos"))]
#[derive(Clone)]
pub(crate) struct HostSha256 {
    inner: Sha256,
}

#[cfg(not(target_os = "macos"))]
impl HostSha256 {
    pub(crate) fn new(_contract: &'static str) -> Result<Self> {
        Ok(Self {
            inner: Sha256::new(),
        })
    }

    pub(crate) fn update(&mut self, bytes: &[u8]) -> Result<()> {
        self.inner.update(bytes);
        Ok(())
    }

    pub(crate) fn finalize(self) -> Result<[u8; 32]> {
        Ok(self.inner.finalize().into())
    }
}

#[cfg(test)]
mod tests {
    use super::HostSha256;
    use sha2::{Digest as _, Sha256};

    fn patterned_bytes(len: usize) -> Vec<u8> {
        (0..len)
            .map(|index| ((index.wrapping_mul(131) ^ (index >> 3)) & 0xff) as u8)
            .collect()
    }

    #[test]
    fn publisher_cycle_p0_host_sha256_matches_software_at_stream_boundaries() {
        for len in [0, 1, 63, 64, 65, 65_535, 65_536, 65_537] {
            let input = patterned_bytes(len);
            let expected: [u8; 32] = Sha256::digest(&input).into();
            for chunk in [1, 7, 64, 4096, 65_536] {
                let mut host = HostSha256::new("HOST_SHA256_PARITY").expect("host init");
                for bytes in input.chunks(chunk) {
                    host.update(bytes).expect("host update");
                }
                assert_eq!(host.finalize().expect("host final"), expected);
            }
        }
    }
}
