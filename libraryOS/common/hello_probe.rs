//! Fixed programs which require Linux startup before their first syscall.
//! Shared by xtask and both consumers of the embedded observation image.
pub const ARCHIVE: &str = "hello_world.archive_exec.elf";
pub const M0B: &str = "hello_world.self_host_m0b.elf";
pub const S1A: &str = "hello_world.self_host_s1a.elf";
pub const S1B: &str = "hello_world.self_host_s1b.elf";
pub const S2A: &str = "hello_world.self_host_s2a.elf";
pub const S2B: &str = "hello_world.self_host_s2b.elf";
pub const S2B_CANDIDATE: &str = "hello_world.self_host_s2b_candidate.elf";
pub const S3: &str = "hello_world.self_host_s3.elf";

pub fn selected(feature: &str) -> Option<&'static str> {
    match feature {
        "archive-exec-probe" => Some(ARCHIVE),
        "self-host-m0b-probe" => Some(M0B),
        "self-host-s1a-probe" => Some(S1A),
        "self-host-s1b-probe" => Some(S1B),
        "self-host-s2a-probe" => Some(S2A),
        "self-host-s2b-probe" => Some(S2B),
        "self-host-s2b-candidate-probe" => Some(S2B_CANDIDATE),
        "self-host-s3-probe" => Some(S3),
        _ => None,
    }
}
