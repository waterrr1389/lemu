# RAM starts out as zero, so .bss needs no clearing.
  .section .text.start, "ax"
  .globl _start
  .type _start, @function
_start:
  la sp, stack_top
  call main
  .globl halt
halt:
  ebreak
  j halt
  .size _start, . - _start

# Saves the registers on the stack of whoever was interrupted, asks
# `trap(context)` whose turn it is, and continues there.
  .text
  .weak trap
  .globl trap_entry
  .balign 4
  .type trap_entry, @function
trap_entry:
  # After an exception the stack pointer cannot be trusted. The stack that main
  # started on is free by then.
  csrw mscratch, t0
  csrr t0, mcause
  bltz t0, 1f
  la sp, stack_top
1:
  csrr t0, mscratch
  addi sp, sp, -128
  .irp n, 1,3,4,5,6,7,8,9,10,11,12,13,14,15,16,17,18,19,20,21,22,23,24,25,26,27,28,29,30,31
  sw x\n, 4*\n(sp)
  .endr
  csrr t0, mepc
  sw t0, 0(sp)
  mv a0, sp
  call trap
  mv sp, a0
  .globl resume
resume:
  lw t0, 0(sp)
  csrw mepc, t0
  li t0, 0x1880                 # machine mode, interrupts on after mret
  csrw mstatus, t0
  .irp n, 1,3,4,5,6,7,8,9,10,11,12,13,14,15,16,17,18,19,20,21,22,23,24,25,26,27,28,29,30,31
  lw x\n, 4*\n(sp)
  .endr
  addi sp, sp, 128
  mret
  .size trap_entry, . - trap_entry
