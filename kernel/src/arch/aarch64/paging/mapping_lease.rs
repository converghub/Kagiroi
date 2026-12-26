use abi::mapping_lease::{
    MAPPING_LEASE_PERM_EXEC, MAPPING_LEASE_PERM_READ, MAPPING_LEASE_PERM_WRITE,
};

use super::{
    AF, AP_USER_RO, AP_USER_RW, BLOCK, PAGE, PhysAddr, TABLE, UXN, is_canonical_low_addr,
    table_const_ptr_from_phys, table_phys_from_desc, ttbr_base,
};

const AP_MASK: u64 = 0b11 << 6;
const AP_TABLE_NO_EL0: u64 = 1 << 61;
const AP_TABLE_READ_ONLY: u64 = 1 << 62;
const UXN_TABLE: u64 = 1 << 60;
const L1_BLOCK_ADDR_MASK: u64 = 0x0000_FFFF_C000_0000;
const L2_BLOCK_ADDR_MASK: u64 = 0x0000_FFFF_FFE0_0000;
const L3_PAGE_ADDR_MASK: u64 = 0x0000_FFFF_FFFF_F000;

#[derive(Clone, Copy)]
struct EffectiveTablePermissions {
    user_access: bool,
    writable: bool,
    executable: bool,
}

impl EffectiveTablePermissions {
    const fn new() -> Self {
        Self {
            user_access: true,
            writable: true,
            executable: true,
        }
    }

    fn apply_table(&mut self, descriptor: u64) {
        if descriptor & AP_TABLE_NO_EL0 != 0 {
            self.user_access = false;
        }
        if descriptor & AP_TABLE_READ_ONLY != 0 {
            self.writable = false;
        }
        if descriptor & UXN_TABLE != 0 {
            self.executable = false;
        }
    }
}

fn effective_leaf_permissions(descriptor: u64, table: EffectiveTablePermissions) -> u32 {
    if descriptor & AF == 0 || !table.user_access {
        return 0;
    }
    let access = descriptor & AP_MASK;
    if access != AP_USER_RW && access != AP_USER_RO {
        return 0;
    }
    let mut permissions = MAPPING_LEASE_PERM_READ;
    if access == AP_USER_RW && table.writable {
        permissions |= MAPPING_LEASE_PERM_WRITE;
    }
    if descriptor & UXN == 0 && table.executable {
        permissions |= MAPPING_LEASE_PERM_EXEC;
    }
    permissions
}

pub(crate) fn observe_user_mapping_for_lease(l0_phys: u64, va: u64) -> Option<(u64, u32)> {
    observe_user_mapping_with_copy_constraint(l0_phys, va, false)
}

/// Ordinary Kernel memcpy must never touch Device/unknown memory attributes.
/// MappingLease observation itself continues to expose valid Device mappings.
pub(crate) fn observe_user_ram_mapping_for_copy(l0_phys: u64, va: u64) -> Option<(u64, u32)> {
    observe_user_mapping_with_copy_constraint(l0_phys, va, true)
}

fn observe_user_mapping_with_copy_constraint(
    l0_phys: u64,
    va: u64,
    ram_only: bool,
) -> Option<(u64, u32)> {
    let l0_phys = ttbr_base(l0_phys);
    if !is_canonical_low_addr(va) || l0_phys == 0 {
        return None;
    }
    let l0_idx = ((va >> 39) & 0x1ff) as usize;
    let l1_idx = ((va >> 30) & 0x1ff) as usize;
    let l2_idx = ((va >> 21) & 0x1ff) as usize;
    let l3_idx = ((va >> 12) & 0x1ff) as usize;
    let mut permissions = EffectiveTablePermissions::new();

    let l0 = unsafe { &*table_const_ptr_from_phys(PhysAddr::new(l0_phys)) };
    let l0e = l0.0[l0_idx];
    if l0e & 0b11 != TABLE {
        return None;
    }
    permissions.apply_table(l0e);

    let l1_phys = table_phys_from_desc(l0e)?;
    let l1 = unsafe { &*table_const_ptr_from_phys(l1_phys) };
    let l1e = l1.0[l1_idx];
    if l1e & 0b11 == BLOCK {
        let physical = (l1e & L1_BLOCK_ADDR_MASK) + (va & ((1u64 << 30) - 1));
        let actual = effective_leaf_permissions(l1e, permissions);
        return (actual != 0 && (!ram_only || usercopy_ram_attribute_v1(l1e)))
            .then_some((physical, actual));
    }
    if l1e & 0b11 != TABLE {
        return None;
    }
    permissions.apply_table(l1e);

    let l2_phys = table_phys_from_desc(l1e)?;
    let l2 = unsafe { &*table_const_ptr_from_phys(l2_phys) };
    let l2e = l2.0[l2_idx];
    if l2e & 0b11 == BLOCK {
        let physical = (l2e & L2_BLOCK_ADDR_MASK) + (va & ((1u64 << 21) - 1));
        let actual = effective_leaf_permissions(l2e, permissions);
        return (actual != 0 && (!ram_only || usercopy_ram_attribute_v1(l2e)))
            .then_some((physical, actual));
    }
    if l2e & 0b11 != TABLE {
        return None;
    }
    permissions.apply_table(l2e);

    let l3_phys = table_phys_from_desc(l2e)?;
    let l3 = unsafe { &*table_const_ptr_from_phys(l3_phys) };
    let l3e = l3.0[l3_idx];
    if l3e & 0b11 != PAGE {
        return None;
    }
    let physical = (l3e & L3_PAGE_ADDR_MASK) + (va & 0xfff);
    let actual = effective_leaf_permissions(l3e, permissions);
    (actual != 0 && (!ram_only || usercopy_ram_attribute_v1(l3e))).then_some((physical, actual))
}

fn usercopy_ram_attribute_v1(descriptor: u64) -> bool {
    crate::aarch64_mmu_config_contract::usercopy_ram_attribute_v1(descriptor)
}
