ENTRY(_start)

SECTIONS {
  . = 0x80000000;
  .text : { *(.text.start) *(.text*) }
  .rodata : { *(.rodata*) *(.srodata*) }
  .data : { *(.data*) *(.sdata*) }
  /* The stack comes last, behind what has a name and a meaning. */
  .bss : { *(.bss.*) *(.sbss*) *(.bss) }
  /DISCARD/ : { *(.comment) *(.riscv.attributes) *(.eh_frame*) }
}
