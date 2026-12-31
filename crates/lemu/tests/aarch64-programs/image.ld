/* A kernel image, which begins with its header. Nothing in the file may be behind
   .bss, or .bss would be in the file, too. */
SECTIONS {
  . = 0x40200000;
  image_start = .;
  .head   : { *(.head) }
  .text   : { *(.text.start) *(.text .text.*) }
  .rodata : { *(.rodata .rodata.*) }
  .data   : { *(.data .data.*) }
  .bss    : { *(.bss .bss.*) *(COMMON) }
  . = ALIGN(16);
  . += 8192;
  user_stack_top = .;
  . += 8192;
  stack_top = .;
  image_size = . - image_start;
  /DISCARD/ : { *(.comment) *(.note*) *(.eh_frame*) }
}
