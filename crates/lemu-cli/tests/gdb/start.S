# RAM starts out as zero, so .bss needs no clearing.
  .file "start.S"
  .cfi_sections .debug_frame
  .section .text.start, "ax"
  .globl _start
  .type _start, @function
_start:
  # Nobody called this, which ends a list of calls here.
  .cfi_startproc
  .cfi_undefined ra
  la sp, stack_top
  call main
  .globl halt
halt:
  ebreak
  j halt
  .cfi_endproc
  .size _start, . - _start
