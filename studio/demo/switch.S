# Entered by the timer. Saves the task that it interrupted on that task's stack
# and goes on with the other one.
  .text
  .globl enter_switch
  .type enter_switch, @function
  .balign 4
enter_switch:
  addi sp, sp, -128
  sw x1, 4(sp)
  .irp r, 3,4,5,6,7,8,9,10,11,12,13,14,15,16,17,18,19,20,21,22,23,24,25,26,27,28,29,30,31
  sw x\r, \r*4(sp)
  .endr
  csrr t0, mepc
  sw t0, 0(sp)
  mv a0, sp
  call switch_task
  mv sp, a0
  lw t0, 0(sp)
  csrw mepc, t0
  lw x1, 4(sp)
  .irp r, 3,4,5,6,7,8,9,10,11,12,13,14,15,16,17,18,19,20,21,22,23,24,25,26,27,28,29,30,31
  lw x\r, \r*4(sp)
  .endr
  addi sp, sp, 128
  mret
  .size enter_switch, . - enter_switch
