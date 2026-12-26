//! ELF64 header shared by the native IOOS loader and browser process adapter.
pub(crate) fn parse(bytes: &[u8], machine: Option<u16>) -> Option<(u16, u64, usize, usize, usize)> {
    let h: &[u8; 64] = bytes.get(..64)?.try_into().ok()?;
    if &h[..6] != b"\x7fELF\x02\x01" {
        return None;
    }
    let u16_at = |i| u16::from_le_bytes([h[i], h[i + 1]]);
    let kind = u16_at(16);
    if !matches!(kind, 2 | 3) || machine.is_some_and(|id| u16_at(18) != id) {
        return None;
    }
    let entry = u64::from_le_bytes(h[24..32].try_into().ok()?);
    let offset = u64::from_le_bytes(h[32..40].try_into().ok()?);
    Some((
        kind,
        entry,
        usize::try_from(offset).ok()?,
        u16_at(54) as usize,
        u16_at(56) as usize,
    ))
}
