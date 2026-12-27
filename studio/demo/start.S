# RAM starts out as zero, so .bss needs no clearing.
  .section .text.start, "ax"
  .globl _start
  .type _start, @function
_start:
  la sp, stack_top
  call main
halt:
  ebreak
  .size _start, . - _start

  .bss
  .balign 16
  .type stack, @object
  .size stack, 4096
stack:
  .skip 4096
stack_top:
