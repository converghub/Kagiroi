use crate::arch::x86_64::cpu::{MAX_CORE, current_core_id};
use x86_64::structures::gdt::{Descriptor, GlobalDescriptorTable, SegmentSelector};
use x86_64::structures::tss::TaskStateSegment;
use x86_64::{VirtAddr, instructions::tables::load_tss};

pub const DOUBLE_FAULT_IST_INDEX: u16 = 0;
const IST_STACK_PAGES: usize = 5;
const KERNEL_STACK_PAGES: usize = 8;

#[repr(C, align(16))]
struct PerCpuGdt {
    gdt: GlobalDescriptorTable,
    selectors: Selectors,
}

struct PerCpu {
    gdt: PerCpuGdt,
    tss: TaskStateSegment,
    ist_stack: [u8; 4096 * IST_STACK_PAGES],
    kernel_stack: [u8; 4096 * KERNEL_STACK_PAGES],
}

static mut PER_CPU: [PerCpu; MAX_CORE] = unsafe { core::mem::zeroed() };

pub struct Selectors {
    pub code: SegmentSelector,
    pub data: SegmentSelector,
    pub user_code: SegmentSelector,
    pub user_data: SegmentSelector,
    pub tss: SegmentSelector,
}

pub fn init_bsp() {
    unsafe { init_per_cpu(0) }
}

pub unsafe fn init_ap(core_id: usize) {
    unsafe {
        init_per_cpu(core_id);
    }
}

unsafe fn init_per_cpu(id: usize) {
    unsafe {
        let pc = &mut PER_CPU[id];
        pc.tss = TaskStateSegment::new();

        // Use new_truncate to defend against any stray upper bits
        let ist_top = VirtAddr::new_truncate(
            (&pc.ist_stack as *const _ as u64) + 4096 * IST_STACK_PAGES as u64,
        );
        pc.tss.interrupt_stack_table[DOUBLE_FAULT_IST_INDEX as usize] = ist_top;

        let kstack_top = VirtAddr::new_truncate(
            (&pc.kernel_stack as *const _ as u64) + 4096 * KERNEL_STACK_PAGES as u64,
        );
        pc.tss.privilege_stack_table[0] = kstack_top;

        let mut gdt = GlobalDescriptorTable::new();
        let code = gdt.add_entry(Descriptor::kernel_code_segment());
        let data = gdt.add_entry(Descriptor::kernel_data_segment());
        let udata = gdt.add_entry(Descriptor::user_data_segment());
        let ucode = gdt.add_entry(Descriptor::user_code_segment());
        let tss_sel = gdt.add_entry(Descriptor::tss_segment(&pc.tss));

        pc.gdt = PerCpuGdt {
            gdt,
            selectors: Selectors {
                code,
                data,
                user_code: ucode,
                user_data: udata,
                tss: tss_sel,
            },
        };

        pc.gdt.gdt.load();
        use x86_64::instructions::segmentation::{CS, DS, Segment};
        CS::set_reg(pc.gdt.selectors.code);
        DS::set_reg(pc.gdt.selectors.data);
        load_tss(pc.gdt.selectors.tss);
    }
}

pub fn kernel_stack_top_for_core(core_id: usize) -> VirtAddr {
    if core_id >= MAX_CORE {
        return VirtAddr::new_truncate(0);
    }
    let base = unsafe { core::ptr::addr_of!(PER_CPU[core_id].kernel_stack) as u64 };
    VirtAddr::new_truncate(base + 4096 * KERNEL_STACK_PAGES as u64)
}

pub fn get_user_segments() -> (SegmentSelector, SegmentSelector) {
    let id = current_core_id();
    unsafe {
        let sel = &PER_CPU[id].gdt.selectors;
        (sel.user_code, sel.user_data)
    }
}
