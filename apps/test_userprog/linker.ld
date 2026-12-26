ENTRY(_start)

SECTIONS {
    . = 0x400000;

    .text ALIGN(4K) : {
        KEEP(*(.text._start))  /* エントリーポイントを最初に配置 */
        *(.text .text.*)
    }

    . = ALIGN(4K);

    .rodata : {
        *(.rodata .rodata.*)
    }

    . = ALIGN(4K);

    .data : {
        *(.data .data.*)
    }

    . = ALIGN(4K);

    .bss : {
        *(.bss .bss.*)
        *(COMMON)
    }

    /DISCARD/ : {
        *(.eh_frame*)
        *(.note*)
        *(.comment)
    }
}