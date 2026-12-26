/* Same-address-space Linux libOS image (AArch64). The loader maps the text
 * segment R+X and the data segment R+W at these link addresses: the top
 * 1 MiB of the Linux break area (0x3_3000_0000, the Kernel's `HEAP_BASE`),
 * right below the Linux mmap base (0x3_3200_0000), within branch reach of
 * the libraries mapped there. `LINUX_LIBOS_BASE_V1` in src/lib.rs must equal
 * the address below. */
ENTRY(_start)

PHDRS {
    text PT_LOAD FLAGS(5);
    data PT_LOAD FLAGS(6);
    tramp PT_LOAD FLAGS(7);
}

SECTIONS {
    . = 0x331F00000;

    .text : {
        __libos_text_start = .;
        KEEP(*(.text._start))
        *(.text .text.*)
        *(.rodata .rodata.*)
        . = ALIGN(4K);
        __libos_text_end = .;
    } :text

    .data : {
        __libos_data_start = .;
        KEEP(*(.data.libos_config))
        *(.data .data.*)
        *(.got .got.*)
    } :data

    .bss : {
        *(.bss .bss.*)
        *(COMMON)
        . = ALIGN(4K);
        __libos_data_end = .;
    } :data

    /* Call-site trampolines, written at run time and executed: R+W+X, no
     * file bytes. Within branch reach (128 MiB) of the libraries that start
     * at the Linux mmap base. */
    . = ALIGN(4K);
    .libos_tramp (NOLOAD) : {
        __libos_tramp_start = .;
        *(.libos_tramp)
        . = ALIGN(4K);
        __libos_tramp_end = .;
    } :tramp

    /* The first writable byte follows the last code page. Verify the
     * linker addresses here, never compare distinct Rust static objects. */
    ASSERT(__libos_text_end == LIBOS_CONFIG, "configuration must immediately follow text")
    ASSERT(__libos_data_start == LIBOS_CONFIG, "configuration must start the writable segment")
    ASSERT(libos_tramp_end - libos_tramp_template <= 240, "libOS trampoline exceeds its slot")

    /* Keep the entire image, including zero-filled trampolines, inside the
     * loader's LINUX_LIBOS_LIMIT_V1. Reject overflow before making a boot image. */
    ASSERT(__libos_tramp_end <= 0x332000000, "linux_libos exceeds its 1 MiB loader window")

    /DISCARD/ : {
        *(.eh_frame*)
        *(.note*)
        *(.comment)
    }
}
