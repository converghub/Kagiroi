//! Executes only the independent byte oracle, not GPU/GTK/live authority.
#[allow(dead_code)]
#[path = "../src/runtime/tasks/mac_graphics_pixels.rs"]
mod pixels;

#[allow(dead_code)]
#[path = "../src/ui/window/owned_alpha.rs"]
mod owned_alpha;

#[test]
fn stride_padding_is_excluded_after_actual_alpha_normalization() {
    use pixels::{Geometry, PixelHashes};
    use sha2::{Digest, Sha256};
    let shm = [
        0x00010203u32,
        0x80102030,
        0xdeadbeef,
        0xff040506,
        0x00070809,
        0xaabbccdd,
    ];
    for format in [0, 1] {
        let alpha = owned_alpha::OwnedSurfaceAlpha::from_shm(format).unwrap();
        let normalized: Vec<u32> = shm
            .chunks_exact(3)
            .flat_map(|row| row[..2].iter().map(|pixel| alpha.normalize(*pixel)))
            .collect();
        let bgra: Vec<u8> = normalized.iter().flat_map(|p| p.to_le_bytes()).collect();
        let rgb: Vec<u8> = normalized
            .iter()
            .flat_map(|p| {
                let b = p.to_le_bytes();
                [b[2], b[1], b[0]]
            })
            .collect();
        let expected = PixelHashes {
            rgb: Sha256::digest(&rgb).into(),
            bgra: Sha256::digest(&bgra).into(),
        };
        assert_eq!(
            pixels::hashes(
                &normalized,
                Geometry {
                    width: 2,
                    height: 2
                }
            ),
            Some(expected)
        );
        assert_eq!(
            pixels::hashes_bytes(
                &bgra,
                Geometry {
                    width: 2,
                    height: 2
                }
            ),
            Some(expected)
        );
        assert_eq!(pixels::bgra_digest(&normalized), expected.bgra);
        let mut changed_padding = shm;
        changed_padding[2] ^= u32::MAX;
        changed_padding[5] ^= u32::MAX;
        let normalized_changed_padding: Vec<u32> = changed_padding
            .chunks_exact(3)
            .flat_map(|row| row[..2].iter().map(|pixel| alpha.normalize(*pixel)))
            .collect();
        assert_eq!(
            pixels::bgra_digest(&normalized_changed_padding),
            expected.bgra
        );
    }
}
