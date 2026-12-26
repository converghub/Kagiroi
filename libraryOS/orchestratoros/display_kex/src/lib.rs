//! Compile the signed DisplayOS image separately so the guest compiler can map
//! it and the OrchestratorOS library within its per-file workspace limit.
#![no_std]

#[cfg(all(
    feature = "embed",
    target_os = "none",
    not(feature = "resident-images")
))]
pub static DISPLAYOS_KEX: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/displayos.kex"));

#[cfg(all(feature = "embed", target_os = "none", feature = "resident-images"))]
pub static DISPLAYOS_KEX: &[u8] = {
    const IMAGE: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/displayos.kex"));
    // SAFETY: linked once, read-only, at the same address in both links.
    #[unsafe(link_section = ".resident.packages")]
    static FILE: [u8; IMAGE.len()] = *include_bytes!(concat!(env!("OUT_DIR"), "/displayos.kex"));
    &FILE
};
