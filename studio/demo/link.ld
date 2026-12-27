ENTRY(_start)

SECTIONS {
  . = 0x80000000;
  .text : { *(.text.start) *(.text*) }
  .rodata : { *(.rodata*) *(.srodata*) }
  .data : { *(.data*) *(.sdata*) }
  .bss : {
    *(.bss.used) *(.bss.window) *(.bss.limit) *(.bss.alarms)
    *(.bss*) *(.sbss*)
  }
  /DISCARD/ : { *(.comment) *(.riscv.attributes) *(.eh_frame*) }
}

/* The demo depends on what an overflowing window runs into. */
ASSERT(limit == window + 32, "limit must directly follow window")
