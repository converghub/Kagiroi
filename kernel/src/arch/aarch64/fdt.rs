use crate::arch::aarch64::cpu::MAX_CORE;

const FDT_MAGIC: u32 = 0xD00D_FEED;
const FDT_BEGIN_NODE: u32 = 0x1;
const FDT_END_NODE: u32 = 0x2;
const FDT_PROP: u32 = 0x3;
const FDT_NOP: u32 = 0x4;
const FDT_END: u32 = 0x9;

const HEADER_MIN_BYTES: usize = 40;
const DTB_TOTAL_MAX_BYTES: u32 = 2 * 1024 * 1024;
const DTB_STRUCT_MAX_BYTES: u32 = 1024 * 1024;
const DTB_STRINGS_MAX_BYTES: u32 = 1024 * 1024;
const MAX_DEPTH: usize = 32;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PsciMethod {
    Hvc,
    Smc,
}

#[derive(Clone, Copy, Debug)]
pub struct CpuTopology {
    pub cpu_count: usize,
    pub mpidrs: [u64; MAX_CORE],
    pub psci_method: Option<PsciMethod>,
    pub from_boot_pointer: bool,
    pub rng_seed_range: Option<(usize, usize)>,
}

impl Default for CpuTopology {
    fn default() -> Self {
        Self {
            cpu_count: 0,
            mpidrs: [0; MAX_CORE],
            psci_method: None,
            from_boot_pointer: false,
            rng_seed_range: None,
        }
    }
}

#[derive(Clone, Copy, Debug, Default)]
struct CpuNodeState {
    is_cpu_device: bool,
    disabled: bool,
    reg: Option<u64>,
}

#[derive(Clone, Copy, Debug, Default)]
struct Header {
    total_size: u32,
    off_struct: u32,
    off_strings: u32,
    size_strings: u32,
    size_struct: u32,
}

#[inline]
fn align4(value: usize) -> usize {
    (value + 3) & !3
}

#[inline]
unsafe fn read_be32(ptr: *const u8) -> u32 {
    unsafe { u32::from_be(core::ptr::read_unaligned(ptr as *const u32)) }
}

unsafe fn parse_header(base: *const u8) -> Option<Header> {
    unsafe {
        let magic = read_be32(base);
        if magic != FDT_MAGIC {
            return None;
        }
        let total_size = read_be32(base.add(4));
        let off_struct = read_be32(base.add(8));
        let off_strings = read_be32(base.add(12));
        let size_strings = read_be32(base.add(32));
        let size_struct = read_be32(base.add(36));
        if total_size < HEADER_MIN_BYTES as u32 || total_size > DTB_TOTAL_MAX_BYTES {
            return None;
        }
        if size_struct > DTB_STRUCT_MAX_BYTES || size_strings > DTB_STRINGS_MAX_BYTES {
            return None;
        }
        if off_struct < HEADER_MIN_BYTES as u32 || off_strings < HEADER_MIN_BYTES as u32 {
            return None;
        }
        let total = total_size as usize;
        let struct_end = (off_struct as usize).checked_add(size_struct as usize)?;
        let strings_end = (off_strings as usize).checked_add(size_strings as usize)?;
        if struct_end > total || strings_end > total {
            return None;
        }
        Some(Header {
            total_size,
            off_struct,
            off_strings,
            size_strings,
            size_struct,
        })
    }
}

unsafe fn cstr_bytes(ptr: *const u8, max_len: usize) -> Option<&'static [u8]> {
    unsafe {
        if max_len == 0 {
            return None;
        }
        let mut i = 0usize;
        while i < max_len {
            let b = core::ptr::read_unaligned(ptr.add(i));
            if b == 0 {
                return Some(core::slice::from_raw_parts(ptr, i));
            }
            i += 1;
        }
        None
    }
}

#[inline]
fn cstr_eq(bytes: &[u8], lit: &[u8]) -> bool {
    bytes == lit
}

fn parse_u32_cells(value: &[u8]) -> Option<u32> {
    if value.len() < 4 {
        return None;
    }
    Some(u32::from_be_bytes([value[0], value[1], value[2], value[3]]))
}

fn parse_reg(value: &[u8], addr_cells: u32) -> Option<u64> {
    if addr_cells == 0 {
        return None;
    }
    let bytes = (addr_cells as usize).saturating_mul(4);
    if value.len() < bytes {
        return None;
    }
    if bytes >= 8 {
        let start = bytes - 8;
        let mut out = 0u64;
        for &b in &value[start..start + 8] {
            out = (out << 8) | b as u64;
        }
        Some(out)
    } else {
        let mut out = 0u64;
        for &b in &value[..bytes] {
            out = (out << 8) | b as u64;
        }
        Some(out)
    }
}

fn contains_compatible(value: &[u8], needle: &[u8]) -> bool {
    let mut i = 0usize;
    while i < value.len() {
        let mut j = i;
        while j < value.len() && value[j] != 0 {
            j += 1;
        }
        if j > i && &value[i..j] == needle {
            return true;
        }
        if j == value.len() {
            break;
        }
        i = j + 1;
    }
    false
}

/// Returns the DTB `totalsize` field when the header is readable and valid.
///
/// # Safety
/// `dtb_phys` must point to a boot-provided DTB header that is mapped into the
/// kernel address space and readable for at least the fixed FDT header size.
pub unsafe fn dtb_total_size(dtb_phys: u64) -> Option<u32> {
    unsafe {
        let base = crate::arch::aarch64::phys_to_virt(dtb_phys) as *const u8;
        parse_header(base).map(|hdr| hdr.total_size)
    }
}

/// Reads the fixed DTB header fields used by early boot diagnostics.
///
/// # Safety
/// `dtb_phys` must point to a mapped, readable DTB header. The caller is
/// responsible for ensuring the physical address came from trusted boot input.
pub unsafe fn dtb_header_probe(dtb_phys: u64) -> (u32, u32, u32, u32, u32, u32) {
    unsafe {
        let base = crate::arch::aarch64::phys_to_virt(dtb_phys) as *const u8;
        let magic = read_be32(base);
        let total_size = read_be32(base.add(4));
        let off_struct = read_be32(base.add(8));
        let off_strings = read_be32(base.add(12));
        let size_strings = read_be32(base.add(32));
        let size_struct = read_be32(base.add(36));
        (
            magic,
            total_size,
            off_struct,
            off_strings,
            size_strings,
            size_struct,
        )
    }
}

/// Parses CPU topology and PSCI method information from the boot DTB.
///
/// # Safety
/// `dtb_phys` must refer to a mapped, immutable DTB whose declared structure
/// and strings blocks are readable for the duration of parsing.
pub unsafe fn parse_cpu_topology(dtb_phys: u64) -> Option<CpuTopology> {
    unsafe {
        let base = crate::arch::aarch64::phys_to_virt(dtb_phys) as *const u8;
        let hdr = parse_header(base)?;
        let mut topo = CpuTopology::default();
        let mut addr_cells = 2u32;

        let strings = base.add(hdr.off_strings as usize);
        let strings_len = hdr.size_strings as usize;
        let struct_end = (hdr.off_struct as usize) + (hdr.size_struct as usize);
        let mut off = hdr.off_struct as usize;

        let mut depth = 0usize;
        let mut chosen = false;
        let mut in_cpus = [false; MAX_DEPTH];
        let mut in_psci = [false; MAX_DEPTH];
        let mut is_cpu_node = [false; MAX_DEPTH];
        let mut cpu_state = [CpuNodeState::default(); MAX_DEPTH];

        while off < struct_end {
            let token = read_be32(base.add(off));
            off += 4;
            match token {
                FDT_BEGIN_NODE => {
                    if depth >= MAX_DEPTH {
                        return None;
                    }
                    let name_ptr = base.add(off);
                    let remain = struct_end.saturating_sub(off);
                    let name = cstr_bytes(name_ptr, remain)?;
                    off = align4(off + name.len() + 1);

                    if depth == 1 {
                        chosen = name == b"chosen";
                    }
                    let parent_depth = depth.checked_sub(1);
                    let parent_in_cpus = parent_depth.map(|d| in_cpus[d]).unwrap_or(false);
                    let parent_in_psci = parent_depth.map(|d| in_psci[d]).unwrap_or(false);

                    in_cpus[depth] = parent_in_cpus || (depth == 1 && cstr_eq(name, b"cpus"));
                    in_psci[depth] = parent_in_psci || (depth == 1 && cstr_eq(name, b"psci"));

                    let cpu_like = name.starts_with(b"cpu");
                    is_cpu_node[depth] = parent_in_cpus && cpu_like;
                    cpu_state[depth] = CpuNodeState::default();
                    depth += 1;
                }
                FDT_END_NODE => {
                    if depth == 0 {
                        return None;
                    }
                    depth -= 1;
                    if is_cpu_node[depth] {
                        let state = cpu_state[depth];
                        if state.is_cpu_device && !state.disabled {
                            if let Some(mpidr) = state.reg {
                                if topo.cpu_count < MAX_CORE {
                                    topo.mpidrs[topo.cpu_count] = mpidr;
                                    topo.cpu_count += 1;
                                }
                            }
                        }
                    }
                }
                FDT_PROP => {
                    if depth == 0 {
                        return None;
                    }
                    let len = read_be32(base.add(off)) as usize;
                    let name_off = read_be32(base.add(off + 4)) as usize;
                    off += 8;
                    let val_ptr = base.add(off);
                    let val_end = off.checked_add(len)?;
                    if val_end > struct_end {
                        return None;
                    }
                    let value = core::slice::from_raw_parts(val_ptr, len);
                    off = align4(val_end);

                    if name_off >= strings_len {
                        continue;
                    }
                    let name_ptr = strings.add(name_off);
                    let name_remain = strings_len - name_off;
                    let Some(name) = cstr_bytes(name_ptr, name_remain) else {
                        continue;
                    };

                    if depth == 2 && chosen && name == b"rng-seed" {
                        if topo.rng_seed_range.is_some() {
                            return None;
                        }
                        if (32..=256).contains(&len) {
                            topo.rng_seed_range = Some((val_end - len, len));
                        }
                    }
                    let idx = depth - 1;
                    if in_cpus[idx] && depth == 2 && cstr_eq(name, b"#address-cells") {
                        if let Some(v) = parse_u32_cells(value) {
                            addr_cells = v.max(1);
                        }
                    }
                    if is_cpu_node[idx] {
                        if cstr_eq(name, b"device_type") {
                            if value.starts_with(b"cpu") {
                                cpu_state[idx].is_cpu_device = true;
                            }
                        } else if cstr_eq(name, b"status") {
                            if value.starts_with(b"disabled") {
                                cpu_state[idx].disabled = true;
                            }
                        } else if cstr_eq(name, b"reg") {
                            cpu_state[idx].reg = parse_reg(value, addr_cells);
                        }
                    }
                    if in_psci[idx] {
                        if cstr_eq(name, b"method") {
                            if value.starts_with(b"hvc") {
                                topo.psci_method = Some(PsciMethod::Hvc);
                            } else if value.starts_with(b"smc") {
                                topo.psci_method = Some(PsciMethod::Smc);
                            }
                        } else if cstr_eq(name, b"compatible")
                            && contains_compatible(value, b"arm,psci-1.0")
                            && topo.psci_method.is_none()
                        {
                            topo.psci_method = Some(PsciMethod::Smc);
                        }
                    }
                }
                FDT_NOP => {}
                FDT_END => break,
                _ => return None,
            }
        }

        if topo.cpu_count == 0 {
            return None;
        }
        Some(topo)
    }
}
