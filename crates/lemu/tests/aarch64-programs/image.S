// What a boot loader reads of a kernel image, by the boot protocol of Linux for
// AArch64. The image begins with it, and so does the program.
  .section .head, "ax"
  .type head, @function
head:
  // `_start` uses x1, which has to be 0 like x2 and x3, so `main` gets it as its
  // fifth argument.
  mov x4, x1
  b _start
  .quad 0x200000               // text_offset: 2 MiB behind the start of RAM
  .quad image_size             // with .bss and the stacks
  .quad 1 << 1                 // flags: little-endian, pages of 4 KiB
  .quad 0, 0, 0
  .ascii "ARM\x64"
  .long 0
  .size head, . - head
