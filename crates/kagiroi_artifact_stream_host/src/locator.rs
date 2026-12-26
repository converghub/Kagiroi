#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ArtifactStreamControlPageLocator {
    pub producer_id: u32,
    pub producer_kind: u16,
    pub stream_id: [u8; 16],
    pub control_page_pa: u64,
    pub producer_generation: u64,
    pub publication_seq: u64,
    pub descriptor_digest: [u8; 32],
    pub static_binding_digest: [u8; 32],
}

pub fn parse_exact_lower_hex<const N: usize>(raw: &str) -> Option<[u8; N]> {
    if raw.len() != N * 2
        || !raw
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
    {
        return None;
    }
    let mut out = [0u8; N];
    for (index, slot) in out.iter_mut().enumerate() {
        *slot = u8::from_str_radix(&raw[index * 2..index * 2 + 2], 16).ok()?;
    }
    Some(out)
}
