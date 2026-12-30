// Causes exceptions at both levels and prints what the handler finds. How the
// addresses differ from that of `causes` is the same wherever they are.
#include "board.h"

void causes(void);
extern char data[];

__asm__(
  ".globl causes\n"
  "causes:\n"
  "  svc #0x1234\n"
  "  brk #0x42\n"
  "  .word 0\n"
  "  mrs x0, spsr_el1\n"  // only for EL1
  "  mrs x0, daif\n"      // EL0 may be allowed to
  "  hvc #0\n"            // the firmware is not called from EL0
  "  smc #0\n"
  "  hlt #0xf000\n"       // nor the debugger
  "  hlt #1\n"
  "  dc zva, x20\n"
  "  mov x0, #0\n"
  "  ldr x0, [x19, #1]\n"
  "  str w0, [x19, #2]\n"
  "  ldar w0, [x20]\n"
  "  svc #0xffff\n"
  "  .data\n"
  "  .balign 64\n"
  "data: .zero 64\n"
  "  .text\n");

static int round_number;

static void again(void) {
  __asm__ volatile("mov x19, %0\n add x20, %0, #1\n mov w0, #0x99\n b causes"
                   : : "r"(data) : "x0", "x19", "x20");
}

void handle_exception(struct frame *frame) {
  unsigned long esr = READ(esr_el1), far = READ(far_el1), class = esr >> 26;
  print_hex(frame->state >> 2 & 3);
  put('+');
  print_hex(frame->pc - (unsigned long)causes);
  print(": ");
  print_hex(esr);
  if (class == 0x24 || class == 0x25) {
    put(' ');
    print_hex(far - (unsigned long)data);
  }
  put('\n');
  if (class == 0x15) {
    if ((esr & 0xffff) != 0xffff) return;
    if (round_number++) finish(7);
    enter_user(again);
  }
  frame->pc += 4;
}

int main(void) {
  __asm__ volatile("mov x19, %0\n add x20, %0, #1\n" : : "r"(data) : "x19", "x20");
  // What the firmware and the debugger answer is another program's business.
  __asm__ volatile("mov x0, #0x99\n svc #0\n brk #1\n .word 0\n smc #0\n hlt #1\n"
                   "ldr x0, [x19, #1]\n str w0, [x19, #2]\n svc #0xffff"
                   : : : "x0", "x19", "x20", "memory");
  finish(1);
}
