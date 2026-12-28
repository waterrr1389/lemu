ENTRY(_start)
PHDRS { firmware PT_LOAD; start PT_LOAD; kernel PT_LOAD; }
SECTIONS {
  .firmware 0x80000000 : { *(.firmware) } :firmware
  .start 0x80100000 : { *(.start) } :start
  .kernel 0x80400000 : { *(.kernel) } :kernel
}
