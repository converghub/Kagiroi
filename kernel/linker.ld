/* カーネルのリンカスクリプト */
ENTRY(start)

SECTIONS
{
    /* ---- AP Trampoline section (phys=0x7000) ---- */
    .ap_tramp 0x7000 : AT(0x7000) {
        KEEP(*(.ap_tramp))
    }

    /* カーネルは高位アドレスにマッピングされる */
    . = 0xffffffff80000000;

    .text ALIGN(4K) : AT(ADDR(.text) - 0xffffffff80000000)
    {
        *(.text .text.*)
    }

    .rodata ALIGN(4K) : AT(ADDR(.rodata) - 0xffffffff80000000)
    {
        *(.rodata .rodata.*)
    }

    .data ALIGN(4K) : AT(ADDR(.data) - 0xffffffff80000000)
    {
        *(.data .data.*)
    }

    .bss ALIGN(4K) : AT(ADDR(.bss) - 0xffffffff80000000)
    {
        *(.bss .bss.*)
        *(COMMON)
    }

    /* カーネルスタックの予約 */
    . = ALIGN(4K);
    __kernel_stack_start = .;
    . = . + 0x20000;  /* 128KiB */
    __kernel_stack_end = .;

    /DISCARD/ : {
        *(.eh_frame)
        *(.note.gnu.build-id)
    }
} 