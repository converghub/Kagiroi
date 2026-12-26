/* Test input for xtask. Each executable segment is an independent,
 * position-independent leaf. No part of this ELF is a service startup. */
ENTRY(reader_lead)
PHDRS {
    lead PT_LOAD FLAGS(5);
    rest PT_LOAD FLAGS(5);
}
SECTIONS {
    .reader.lead 0x10000 : { KEEP(*(.reader.lead)) } :lead
    .reader.rest 0x20000 : { KEEP(*(.reader.rest)) } :rest
    .unexpected : { *(.text*) *(.rodata*) *(.got*) *(.plt*) *(.data*) *(.bss*) }
    ASSERT(SIZEOF(.unexpected) == 0, "reader fixture has references outside the leaf")
    /DISCARD/ : { *(.eh_frame*) *(.note*) *(.comment) }
}
