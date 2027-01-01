// The compiler of the C files uses no vector register, so this is written by hand.
  .arch_extension simd

// void copy(void *to, const void *from): copies 16 bytes by way of V0.
  .text
  .globl copy
  .type copy, @function
copy:
  ldr q0, [x1]
  str q0, [x0]
  ret
  .size copy, . - copy
