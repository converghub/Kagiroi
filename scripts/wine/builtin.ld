/* PE export RVAs are unsigned. Wine 8 puts its built-in PE header
 * reservation in .init. Keep it below every exported entry point. */
SECTIONS { .init : { KEEP (*(.init)) } }
INSERT BEFORE .text;
SECTIONS { .rodata : { *(.rodata .rodata.*) } }
INSERT AFTER .text;
