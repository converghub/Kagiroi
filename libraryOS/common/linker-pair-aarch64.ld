/* Fixed, opt-in AArch64 development layout. Both links use the same
 * state addresses. No code is ever mapped writable or copied by EL0. */
ENTRY(_start)
PHDRS {
    text PT_LOAD FLAGS(5);
    rodata PT_LOAD FLAGS(4);
    other_text PT_LOAD FLAGS(5);
    other_rodata PT_LOAD FLAGS(4);
    packages PT_LOAD FLAGS(4);
    data PT_LOAD FLAGS(6);
}
SECTIONS {
    initial = DEFINED(RESIDENT_ROOT) || DEFINED(RESIDENT_COMPAT);
    stride = initial ? 0x00800000 : (DEFINED(RESIDENT_WIDE) ? 0x02000000 : 0x00100000);
    load_align = initial ? 0x00200000 : 0x1000;
    second = 0x03000000 + stride;
    package_base = second + stride;
    shared = package_base + (DEFINED(RESIDENT_ROOT) ? 0x03800000 : 0);
    base = DEFINED(RESIDENT_NEXT_IMAGE) ? second : 0x03000000;
    resident_primary_turn = 0x03001000;
    resident_secondary_turn = second + 4096;
    . = base;
    .text : {
        resident_text_start = .;
        KEEP(*(.text._start))
        . = ALIGN(4K);
        KEEP(*(.text.resident_turn))
        . = DEFINED(RESIDENT_WIDE) ? ALIGN(4K) : .;
        *(.text .text.*)
        resident_text_end = .;
    } :text
    ASSERT(resident_turn_v1 == base + 4096, "resident turn entry moved")
    .rodata ALIGN(load_align) : {
        KEEP(*(.rodata.image_id))
        . = DEFINED(RESIDENT_WIDE) ? ADDR(.rodata) + 16 : .;
        *(.rodata .rodata.*)
    } :rodata
    ASSERT(. <= base + stride, "resident executable exceeds slot")
    .peer_text second : { KEEP(*(.paired.text)) } :other_text
    resident_peer_start = ADDR(.peer_text);
    resident_peer_end = ADDR(.peer_text) + SIZEOF(.peer_text);
    .peer_rodata ALIGN(load_align) : { KEEP(*(.paired.rodata)) } :other_rodata
    ASSERT(DEFINED(RESIDENT_NEXT_IMAGE) || (SIZEOF(.peer_text)>0 && SIZEOF(.peer_rodata)>0),
           "paired image must be linked by xtask")
    ASSERT(SIZEOF(.peer_text) == 0 || . <= package_base, "paired executable exceeds slot")
    .packages package_base : { KEEP(*(.resident.packages)) } :packages
    ASSERT((SIZEOF(.packages) > 0) == DEFINED(RESIDENT_ROOT), "unexpected resident package table")
    ASSERT(SIZEOF(.packages) <= shared - package_base, "boot packages overlap data")
    .data shared : {
        *(.data .data.*)
        *(.got .got.*)
    } :data
    .bss ALIGN(4K) : {
        *(.bss .bss.*)
        *(COMMON)
    } :data
    .plt : { *(.plt .plt.*) } :data
    ASSERT(SIZEOF(.plt)==0, "unbound executable references")
    /DISCARD/ : { *(.eh_frame*) *(.note*) *(.comment) }
}
