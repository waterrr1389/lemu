/* The first megabytes of RAM are where a machine puts the devicetree. */
ENTRY(_start)
SECTIONS {
  . = 0x40200000;
  .text   : { *(.text.start) *(.text .text.*) }
  .rodata : { *(.rodata .rodata.*) }
  . = ALIGN(4096);
  .data   : { *(.data .data.*) }
  .bss    : { *(.bss .bss.*) *(COMMON) }
  . = ALIGN(16);
  . += 8192;
  user_stack_top = .;
  . += 8192;
  stack_top = .;
  /DISCARD/ : { *(.comment) *(.note*) *(.eh_frame*) }
}
