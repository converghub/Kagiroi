use bitflags::bitflags;

pub type Capability = abi::capability::CapToken;
pub use abi::capability::Rights;

bitflags! {
    #[derive(Default, Copy, Clone)]
    pub struct Perm: u32 {
        const R = 1 << 0;
        const W = 1 << 1;
        const X = 1 << 2;
        /// Uncacheable (UC) / write-through mapping hint for page_map
        const UC = 1 << 3;
    }
}
