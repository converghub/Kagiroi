//! The pixels of one QEMU screen dump.
use anyhow::{Result, ensure};

/// Canonical P6 RGB pixels only. Header metadata, alpha and pitch padding are
/// excluded exactly as in the guest staging digest; trailing data is rejected.
pub fn canonical_ppm_rgb_pixels(ppm: &[u8], width: u32, height: u32) -> Result<&[u8]> {
    let mut at = 0usize;
    fn token<'a>(ppm: &'a [u8], at: &mut usize) -> Result<&'a [u8]> {
        loop {
            while *at < ppm.len() && ppm[*at].is_ascii_whitespace() {
                *at += 1;
            }
            ensure!(
                *at < 8192 && *at < ppm.len(),
                "INPUT_FRAME_PPM_HEADER_INVALID"
            );
            if ppm[*at] != b'#' {
                break;
            }
            while *at < ppm.len() && ppm[*at] != b'\n' {
                *at += 1;
            }
        }
        let start = *at;
        while *at < ppm.len() && !ppm[*at].is_ascii_whitespace() {
            *at += 1;
        }
        ensure!(*at < 8192 && *at > start, "INPUT_FRAME_PPM_HEADER_INVALID");
        Ok(&ppm[start..*at])
    }
    ensure!(
        token(ppm, &mut at)? == b"P6",
        "INPUT_FRAME_PPM_FORMAT_INVALID"
    );
    let parse = |v: &[u8]| -> Result<u32> { Ok(std::str::from_utf8(v)?.parse()?) };
    ensure!(
        parse(token(ppm, &mut at)?)? == width
            && parse(token(ppm, &mut at)?)? == height
            && token(ppm, &mut at)? == b"255",
        "INPUT_FRAME_PPM_GEOMETRY_INVALID"
    );
    ensure!(
        ppm.get(at).is_some_and(u8::is_ascii_whitespace),
        "INPUT_FRAME_PPM_SEPARATOR_INVALID"
    );
    at += 1;
    let size = usize::try_from(width)?
        .checked_mul(usize::try_from(height)?)
        .and_then(|v| v.checked_mul(3))
        .filter(|v| *v > 0 && *v <= 64 * 1024 * 1024)
        .ok_or_else(|| anyhow::anyhow!("INPUT_FRAME_PPM_SIZE_INVALID"))?;
    ensure!(
        ppm.len().checked_sub(at) == Some(size),
        "INPUT_FRAME_PPM_LENGTH_INVALID"
    );
    Ok(&ppm[at..])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_exact_pixels_of_the_expected_size_are_returned() {
        let pixels = [1u8, 2, 3, 4, 5, 6];
        let dump = |header: &str| [header.as_bytes(), &pixels].concat();
        for header in ["P6\n2 1\n255\n", "P6 # QEMU\n2 1\n255\n"] {
            assert_eq!(
                canonical_ppm_rgb_pixels(&dump(header), 2, 1).unwrap(),
                pixels
            );
        }
        let mut longer = dump("P6\n2 1\n255\n");
        longer.push(0);
        for (bytes, reason) in [
            (longer.clone(), "a trailing byte"),
            (longer[..longer.len() - 2].to_vec(), "a missing byte"),
            (dump("P5\n2 1\n255\n"), "another format"),
            (dump("P6\n1 2\n255\n"), "another size"),
            (dump("P6\n2 1\n65535\n"), "another depth"),
            (b"P6\n2 1".to_vec(), "a cut header"),
        ] {
            assert!(canonical_ppm_rgb_pixels(&bytes, 2, 1).is_err(), "{reason}");
        }
    }
}
