/* Kagiroi aarch64 bare-metal linker script (QEMU virt) */

ENTRY(_start)

KERNEL_PHYS_BASE = 0x40080000;
AARCH64_BOOT_STACK_SIZE = 0x1c0000;
AARCH64_EL1_STACK_SLOT_SIZE = 0x200000;
AARCH64_EL1_STACK_CORES = 4;
AARCH64_EL1_EMERGENCY_OFFSET = 0x20000;
AARCH64_EL1_EMERGENCY_SIZE = 0x10000;

SECTIONS
{
    /* Keep the switch code outside both 4 MiB slots. Only the paired
       diagnostic links have a boot branch and this fixed virtual layout. */
    __kernel_exec_start = KERNEL_PHYS_BASE;
    . = KERNEL_PHYS_BASE;
    .handoff : {
        KEEP(*(.kagiroi_handoff))
    }
    __kagiroi_paired = DEFINED(KAGIROI_EL1_PRIMARY) || DEFINED(KAGIROI_EL1_SECOND);
    . = __kagiroi_paired ? 0x40200000 : .;
    .text : {
        KEEP(*(.text._start))
        KEEP(*(.text._start.*))
        *(.text .text.*)
        __kagiroi_body_start = .;
        /* A strong replacement may remove the last link-time reference
           to A's fallback. Keep that pre-existing entry stable as well. */
        KEEP(*(.kagiroi_live_body.original))
        KEEP(*(.kagiroi_live_body.clock.*))
        *(.kagiroi_live_body .kagiroi_live_body.*)
        /* A suspended cycle call resumes at the new link's continuation.
           No outstanding return address may point into the variable gap. */
        __kagiroi_resume_base = .;
        . += DEFINED(KAGIROI_EL1_PAD) ? KAGIROI_EL1_PAD : 0;
        KEEP(*(.kagiroi_resume))
    }

    /* Keep the exception return addresses stable as the text grows. */
    ASSERT(!__kagiroi_paired || . <= 0x405fe800, "EL1 text exceeds executable slot")
    . = __kagiroi_paired ? 0x405fe800 : .;
    .vectors ALIGN(0x800) : {
        KEEP(*(.vectors))
        __kagiroi_local_exec_end = .;
    }
    __kernel_exec_end = ADDR(.vectors) + SIZEOF(.vectors);
    ASSERT(!DEFINED(KAGIROI_EL1_PRIMARY) || !DEFINED(KAGIROI_EL1_SECOND),
           "two roles on the same EL1 link")
    ASSERT(!__kagiroi_paired || (DEFINED(__kagiroi_vector_b_v1) &&
           SIZEOF(.handoff) > 0 && SIZEOF(.handoff) <= 0x1000 &&
           ADDR(.text) == 0x40200000 && __kernel_exec_end <= 0x40600000),
           "EL1 trial does not fit the fixed slots")
    __kagiroi_body_version = DEFINED(KAGIROI_EL1_GENERATION) ? KAGIROI_EL1_GENERATION :
        (DEFINED(KAGIROI_EL1_SECOND) ? 2 : 1);
    __kagiroi_counter_bias = DEFINED(KAGIROI_COUNTER_FAULT) ? 1 : 0;
    ASSERT(!DEFINED(KAGIROI_LIVE_TOPOLOGY_V2) || (DEFINED(KAGIROI_EL1_GENERATION) &&
        __kagiroi_body_version > 0 && __kagiroi_body_version <= 65535),
        "invalid live generation")
    PROVIDE(kagiroi_live_topology_reader = DEFINED(KAGIROI_EL1_SECOND)
        ? kagiroi_live_topology_v2 : kagiroi_live_topology_v1);
    ASSERT(__kagiroi_paired || !DEFINED(KAGIROI_LIVE_CLOCK_STATE_V2),
           "desktop clock migration needs a paired EL1 link and inbox")
    PROVIDE(kagiroi_live_clock_reader = DEFINED(KAGIROI_EL1_SECOND)
        ? kagiroi_live_clock_v2 : kagiroi_live_clock_v1);
    PROVIDE(kagiroi_summary = kagiroi_summary_initial);
    PROVIDE(__kagiroi_original_entry = __vector_table);
    PROVIDE(__kagiroi_alternate_entry = __kagiroi_paired ? __kagiroi_vector_b_v1 : __vector_table);
    /* The inactive bank starts empty. There is no companion in the image. */
    . = __kagiroi_paired ? 0x40a00000 : .;
    ASSERT(__kernel_exec_start < __kernel_exec_end,
           "AArch64 Kernel executable extent is empty")
    ASSERT(__kernel_exec_start >= 0x40000000 && __kernel_exec_end <= 0x80000000,
           "AArch64 Kernel executable extent leaves the first DRAM GiB")

    .data ALIGN(0x1000) : {
        KEEP(*(.data.kagiroi_image_replacement_observer))
        *(.data .data.*)
    }

    /*
     * Every CPU may enter the same normal EL1 mechanisms. The exact pair
     * construction retains its move-only rollback aggregate until one common
     * selector CAS. Optimized exec of a shared member also retains the Linux
     * image rollback state and all staged domains. Reserve 1792 KiB for that
     * chain at the top of the same 2 MiB slot. A 64 KiB emergency stack starts
     * at +128 KiB with unmapped guard pages on both sides.
     * Secondary cores 1..3 use slots 0..2; the BSP uses slot 3. Thus the old
     * boot-stack end remains the end of ALL reserved architecture storage.
     */
    .el1_stacks ALIGN(AARCH64_EL1_STACK_SLOT_SIZE) (NOLOAD) : {
        __el1_stacks_start = .;
        . = . + AARCH64_EL1_STACK_CORES * AARCH64_EL1_STACK_SLOT_SIZE;
        __el1_stacks_end = .;
    }
    __boot_stack_start = __el1_stacks_end - AARCH64_BOOT_STACK_SIZE;
    __boot_stack_end = __el1_stacks_end;
    ASSERT((__el1_stacks_start % AARCH64_EL1_STACK_SLOT_SIZE) == 0,
           "AArch64 EL1 stack slots are not L2 aligned")
    ASSERT(__el1_stacks_end <= 0x80000000,
           "AArch64 permanent EL1 stack L3 tables leave the first DRAM GiB")
    ASSERT(AARCH64_EL1_EMERGENCY_OFFSET > 0 &&
           AARCH64_EL1_EMERGENCY_OFFSET + AARCH64_EL1_EMERGENCY_SIZE < (AARCH64_EL1_STACK_SLOT_SIZE - AARCH64_BOOT_STACK_SIZE),
           "AArch64 emergency stack lacks lower or upper guard")
    ASSERT((__boot_stack_end - __boot_stack_start) >= AARCH64_BOOT_STACK_SIZE,
           "AArch64 boot stack is below the exact initial-pair budget")

    /* Large immutable guest images follow the guarded stacks. */
    .rodata ALIGN(0x1000) : {
        /* Exact private-layout descriptor; no runtime mechanism. */
        KEEP(*(.rodata.kagiroi_execution_identity_layout))
        *(.rodata .rodata.*)
    }

    .kagiroi_boot_archive_extent : {
        KEEP(*(.kagiroi_boot_archive_extent))
    }

    /* The boot packer fills the LinuxCompat extent. Reserve it ahead of BSS and the heap. */
    .kagiroi_guest_rootfs ALIGN(0x1000) (NOLOAD) : {
        __kagiroi_guest_rootfs = .;
        . += DEFINED(kagiroi_guest_rootfs_size) ? kagiroi_guest_rootfs_size : 0;
        __kagiroi_guest_rootfs_end = .;
    }

    .bss ALIGN(0x1000) (NOLOAD) : {
        __bss_start = .;
        *(.bss .bss.*)
        *(COMMON)
        __bss_end = .;
    }

    /* Privileged NX staging. No source or destination address comes from a packet. */
    . = __kagiroi_paired ? ALIGN(0x1000) : .;
    .live_inbox (NOLOAD) : {
        __kagiroi_live_inbox = .;
        . += __kagiroi_paired ? 0x401000 : 0;
    }
    .live_backup (NOLOAD) : {
        __kagiroi_live_backup = .;
        . += DEFINED(KAGIROI_EL1_GENERATION) ? 0x400000 : 0;
    }
    /* Room for newer code of the running Kernel (abi::kernel_code), inside the
       first DRAM GiB like all Kernel code. Nothing of it can execute until a
       checked file was written there. Left out when the image is too large. */
    __kagiroi_live_code = DEFINED(kagiroi_live_code_bytes) &&
        ALIGN(., 0x200000) + kagiroi_live_code_bytes <= 0x80000000 ? ALIGN(., 0x200000) : 0;
    . = __kagiroi_live_code != 0 ? __kagiroi_live_code : .;
    .live_code (NOLOAD) : {
        . += __kagiroi_live_code != 0 ? kagiroi_live_code_bytes : 0;
    }
    __kernel_image_end = .;
    /* The metadata page and the fixed dev-hotload physical reservation
       (abi::dev_hotload::DEV_HOTLOAD_AARCH64_PHYS_BASE) must be disjoint. */
    ASSERT(ALIGN(__kernel_image_end, 0x1000) + 0x1000 <= 0xbc000000,
           "AArch64 Kernel image and metadata overlap the dev-hotload reservation")

    /DISCARD/ : {
        *(.eh_frame)
        *(.note.gnu.build-id)
    }
}
