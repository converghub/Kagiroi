ENTRY(_start)

PHDRS {
    headers PT_LOAD FILEHDR PHDRS FLAGS(4);
    text PT_LOAD FLAGS(5);  /* R + X = 4 + 1 = 5 */
    rodata PT_LOAD FLAGS(4); /* R = 4 */
    data PT_LOAD FLAGS(6);   /* R + W = 4 + 2 = 6 */
}

SECTIONS {
    /* Linux exec supplies AT_PHDR from the mapped, file-backed headers. */
    . = 0x400000 - CONSTANT(MAXPAGESIZE) + SIZEOF_HEADERS;
    .elf_headers : { BYTE(0) } :headers

    . = 0x400000;

    .text ALIGN(4K) : {
        KEEP(*(.text._start))
        *(.text .text.*)
    } :text

    . = ALIGN(4K);

    .rodata : {
        *(.rodata .rodata.*)
    } :rodata

    . = ALIGN(4K);

    .data : {
        *(.data .data.*)
    } :data

    . = ALIGN(4K);

    .bss : {
        *(.bss .bss.*)
        *(COMMON)
    } :data

    /DISCARD/ : {
        *(.eh_frame*)
        *(.note*)
        *(.comment)
    }
}


