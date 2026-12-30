// RAM starts out as zero, so .bss needs no clearing.
  .section .text.start, "ax"
  .globl _start
  .type _start, @function
_start:
  ldr x1, =stack_top
  mov sp, x1
  ldr x1, =vectors
  msr vbar_el1, x1
  isb
  // The address of the devicetree is still in x0.
  bl main
  .size _start, . - _start

// void finish(long code): ends the program through semihosting.
  .globl finish
  .type finish, @function
finish:
  ldr x1, =0x20026 // ADP_Stopped_ApplicationExit
  stp x1, x0, [sp, #-16]!
  mov x1, sp
  mov w0, #0x18 // SYS_EXIT
  .globl halt
halt:
  hlt #0xf000
  b halt
  .size finish, . - finish

// void enter_user(void (*function)(void)): goes on at EL0.
  .globl enter_user
  .type enter_user, @function
enter_user:
  ldr x1, =user_stack_top
  msr sp_el0, x1
  msr elr_el1, x0
  msr spsr_el1, xzr
  eret
  .size enter_user, . - enter_user

// Saves the registers, lets `handle_exception(struct frame *)` change them, and
// returns to where they say.
  .type entry, @function
entry:
  sub sp, sp, #272
  stp x0, x1, [sp, #0]
  stp x2, x3, [sp, #16]
  stp x4, x5, [sp, #32]
  stp x6, x7, [sp, #48]
  stp x8, x9, [sp, #64]
  stp x10, x11, [sp, #80]
  stp x12, x13, [sp, #96]
  stp x14, x15, [sp, #112]
  stp x16, x17, [sp, #128]
  stp x18, x19, [sp, #144]
  stp x20, x21, [sp, #160]
  stp x22, x23, [sp, #176]
  stp x24, x25, [sp, #192]
  stp x26, x27, [sp, #208]
  stp x28, x29, [sp, #224]
  mrs x0, elr_el1
  stp x30, x0, [sp, #240]
  mrs x0, spsr_el1
  str x0, [sp, #256]
  mov x0, sp
  bl handle_exception
  ldr x0, [sp, #256]
  msr spsr_el1, x0
  ldp x30, x0, [sp, #240]
  msr elr_el1, x0
  ldp x28, x29, [sp, #224]
  ldp x26, x27, [sp, #208]
  ldp x24, x25, [sp, #192]
  ldp x22, x23, [sp, #176]
  ldp x20, x21, [sp, #160]
  ldp x18, x19, [sp, #144]
  ldp x16, x17, [sp, #128]
  ldp x14, x15, [sp, #112]
  ldp x12, x13, [sp, #96]
  ldp x10, x11, [sp, #80]
  ldp x8, x9, [sp, #64]
  ldp x6, x7, [sp, #48]
  ldp x4, x5, [sp, #32]
  ldp x2, x3, [sp, #16]
  ldp x0, x1, [sp, #0]
  add sp, sp, #272
  eret
  .size entry, . - entry

// For programs that expect no exception.
  .weak handle_exception
  .type handle_exception, @function
handle_exception:
  mov x0, #99
  b finish
  .size handle_exception, . - handle_exception

  .balign 2048
  .type vectors, @function
vectors:
  .rept 16
  .balign 128
  b entry
  .endr
  .size vectors, . - vectors
