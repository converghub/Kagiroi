use bitflags::bitflags;

bitflags! {
    #[derive(Copy, Clone, Debug)]
    pub struct PagePerm: u32 {
        const R = 1 << 0;
        const W = 1 << 1;
        const X = 1 << 2;
    }
}

impl From<PagePerm> for libos_common::cap::Perm {
    fn from(p: PagePerm) -> Self {
        let mut perm = libos_common::cap::Perm::empty();
        if p.contains(PagePerm::R) {
            perm |= libos_common::cap::Perm::R;
        }
        if p.contains(PagePerm::W) {
            perm |= libos_common::cap::Perm::W;
        }
        if p.contains(PagePerm::X) {
            perm |= libos_common::cap::Perm::X;
        }
        perm
    }
}
