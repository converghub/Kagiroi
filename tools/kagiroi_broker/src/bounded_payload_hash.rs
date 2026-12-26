//! SHA-256 for broker snapshots, C1 assets, prebuilt files and stable file reads.
//! macOS uses its system implementation. Kernel and guest hashes stay
//! unchanged. Every caller still checks the same complete bytes and versions.
use std::io;

#[cfg(target_os = "macos")]
mod platform {
    use std::{ffi::c_void, io};

    // CommonCrypto/CommonDigest.h: CC_LONG is uint32_t on every macOS target.
    // The context belongs to this hasher and no pointer escapes an FFI call.
    #[repr(C)]
    #[derive(Default)]
    struct Context {
        count: [u32; 2],
        hash: [u32; 8],
        wbuf: [u32; 16],
    }

    // CommonCrypto SHA-256 is exported by libSystem, which Rust's macOS
    // target already links. This introduces no package or feature unification.
    #[link(name = "System")]
    unsafe extern "C" {
        fn CC_SHA256_Init(context: *mut Context) -> i32;
        fn CC_SHA256_Update(context: *mut Context, data: *const c_void, len: u32) -> i32;
        fn CC_SHA256_Final(digest: *mut u8, context: *mut Context) -> i32;
    }

    fn checked(result: i32, operation: &str) -> io::Result<()> {
        if result == 1 {
            Ok(())
        } else {
            Err(io::Error::other(format!(
                "snapshot_sha256_{operation}_failed"
            )))
        }
    }

    pub(super) struct Hasher(Context);
    impl Hasher {
        pub(super) fn new() -> io::Result<Self> {
            let mut context = Context::default();
            // SAFETY: context has the header's C layout and is writable for
            // the duration of the call; Init retains no pointer to it.
            checked(unsafe { CC_SHA256_Init(&mut context) }, "init")?;
            Ok(Self(context))
        }

        pub(super) fn update(&mut self, bytes: &[u8]) -> io::Result<()> {
            // CC_LONG is 32-bit even when usize is wider. Splitting prevents
            // truncation for any slice; ordinary snapshot chunks are 1 MiB.
            for chunk in bytes.chunks(u32::MAX as usize) {
                // SAFETY: this initialized context is exclusively borrowed;
                // chunk is readable for exactly the representable length.
                checked(
                    unsafe {
                        CC_SHA256_Update(&mut self.0, chunk.as_ptr().cast(), chunk.len() as u32)
                    },
                    "update",
                )?;
            }
            Ok(())
        }

        pub(super) fn finalize(mut self) -> io::Result<[u8; 32]> {
            let mut digest = [0u8; 32];
            // SAFETY: the context is initialized and owned, and digest has
            // the CC_SHA256_DIGEST_LENGTH bytes Final writes.
            checked(
                unsafe { CC_SHA256_Final(digest.as_mut_ptr(), &mut self.0) },
                "final",
            )?;
            Ok(digest)
        }
    }

    #[cfg(test)]
    #[test]
    fn system_failures_are_errors_without_a_soft_fallback() {
        for operation in ["init", "update", "final"] {
            for result in [0, -1, 2] {
                assert_eq!(
                    checked(result, operation).unwrap_err().to_string(),
                    format!("snapshot_sha256_{operation}_failed")
                );
            }
            checked(1, operation).unwrap();
        }
        assert_eq!(std::mem::size_of::<Context>(), 26 * 4);
        assert_eq!(std::mem::align_of::<Context>(), 4);
    }
}

#[cfg(not(target_os = "macos"))]
mod platform {
    use sha2::{Digest, Sha256};
    use std::io;

    pub(super) struct Hasher(Sha256);
    impl Hasher {
        pub(super) fn new() -> io::Result<Self> {
            Ok(Self(Sha256::new()))
        }
        pub(super) fn update(&mut self, bytes: &[u8]) -> io::Result<()> {
            self.0.update(bytes);
            Ok(())
        }
        pub(super) fn finalize(self) -> io::Result<[u8; 32]> {
            Ok(self.0.finalize().into())
        }
    }
}

pub(super) struct Hasher(platform::Hasher);
impl Hasher {
    pub(super) fn new() -> io::Result<Self> {
        platform::Hasher::new().map(Self)
    }
    pub(super) fn update(&mut self, bytes: &[u8]) -> io::Result<()> {
        self.0.update(bytes)
    }
    pub(super) fn finalize(self) -> io::Result<[u8; 32]> {
        self.0.finalize()
    }
}

pub(super) fn digest(bytes: &[u8]) -> io::Result<[u8; 32]> {
    let mut hash = Hasher::new()?;
    hash.update(bytes)?;
    hash.finalize()
}

#[cfg(test)]
mod tests {
    use super::*;
    use sha2::{Digest, Sha256};

    #[test]
    fn published_sha256_vectors_match() {
        for (bytes, expected) in [
            (
                &b""[..],
                "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855",
            ),
            (
                &b"abc"[..],
                "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad",
            ),
            (
                &b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq"[..],
                "248d6a61d20638b8e5c026930c3e6039a33ce45964ff2167f6ecedd419db06c1",
            ),
        ] {
            assert_eq!(hex::encode(digest(bytes).unwrap()), expected);
        }
    }

    #[test]
    fn streaming_boundaries_and_empty_updates_match_the_workspace_soft_digest() {
        let bytes: Vec<u8> = (0..(2 << 20) + 71).map(|i| (i % 251) as u8).collect();
        for len in [0, 1, 55, 56, 63, 64, 65, 127, 128, 129, bytes.len()] {
            let input = &bytes[..len];
            let expected: [u8; 32] = Sha256::digest(input).into();
            assert_eq!(digest(input).unwrap(), expected);
            for chunk_size in [1, 63, 64, 65, 1 << 20] {
                let mut hash = Hasher::new().unwrap();
                hash.update(&[]).unwrap();
                for chunk in input.chunks(chunk_size) {
                    hash.update(chunk).unwrap();
                    hash.update(&[]).unwrap();
                }
                assert_eq!(
                    hash.finalize().unwrap(),
                    expected,
                    "len={len} chunk={chunk_size}"
                );
            }
        }
    }
}
