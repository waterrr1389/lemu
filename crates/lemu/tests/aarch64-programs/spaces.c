// Runs one program in two address spaces, one after the other: the same addresses,
// but another page of memory. The system writes to it by its physical address.
#include "board.h"

// Where the program has its code, as link.ld says, and its memory with the stack.
#define PROGRAM 0x400000ul
#define PLACE 0x500000ul

enum { FILL, PRINT, END };

typedef unsigned long table[512] __attribute__((aligned(4096)));

static struct space {
  table first, second, third, memory;
} spaces[2];
static int current;

extern char user_image[];

__attribute__((noinline)) static void fill(unsigned long *place) {
  *place = 40 + current;
}

// AttrIndx selects a byte of MAIR_EL1: Normal memory, and a device.
#define VALID 1
#define TABLE 2
#define DEVICE (1 << 2)
#define FOR_EL0 (1 << 6)
#define READ_ONLY (1 << 7)
#define ACCESSED (1 << 10)
#define PXN (1ul << 53)
#define UXN (1ul << 54)

static void make(struct space *space) {
  space->first[0] = (unsigned long)space->second | TABLE | VALID;
  // RAM by its own addresses, for the system.
  space->first[1] = 0x40000000 | UXN | ACCESSED | VALID;
  space->second[0x09000000 >> 21] = 0x09000000 | PXN | UXN | ACCESSED | DEVICE | VALID;
  space->second[PROGRAM >> 21] = (unsigned long)space->third | TABLE | VALID;
  space->third[PROGRAM >> 12 & 511] =
    (unsigned long)user_image | PXN | READ_ONLY | FOR_EL0 | ACCESSED | TABLE | VALID;
  space->third[PLACE >> 12 & 511] =
    (unsigned long)space->memory | PXN | UXN | FOR_EL0 | ACCESSED | TABLE | VALID;
}

__attribute__((noreturn)) static void run(int number) {
  current = number;
  __asm__ volatile(
    "msr ttbr0_el1, %0\n isb\n tlbi vmalle1\n dsb nsh\n"
    "msr sp_el0, %1\n msr elr_el1, %2\n msr spsr_el1, xzr\n isb\n eret"
    : : "r"(&spaces[number]), "r"(PLACE + 4096), "r"(PROGRAM));
  __builtin_unreachable();
}

void handle_exception(struct frame *frame) {
  if (READ(esr_el1) >> 26 != 0x15) {
    show("esr", READ(esr_el1));
    show("far", READ(far_el1));
    finish(1);
  }
  switch (frame->x[8]) {
  case FILL:
    __asm__ volatile("at s1e0w, %0\n isb" : : "r"(frame->x[0]));
    fill((unsigned long *)((READ(par_el1) & 0xfffffffff000) | (frame->x[0] & 0xfff)));
    break;
  case PRINT:
    show("sum", frame->x[0]);
    break;
  default:
    if (current == 1) finish(0);
    run(1);
  }
}

int main(void) {
  make(&spaces[0]);
  make(&spaces[1]);
  __asm__ volatile(
    "msr mair_el1, %0\n msr tcr_el1, %1\n msr ttbr0_el1, %2\n isb\n"
    "mrs x9, sctlr_el1\n orr x9, x9, #1\n msr sctlr_el1, x9\n isb"
    // 39 bits of addresses in the lower half, and none in the upper one.
    : : "r"(0x00fful), "r"(1ul << 32 | 1 << 23 | 25 << 16 | 25), "r"(&spaces[0]) : "x9");
  run(0);
}

// From here on everything is for the program.
#define USER __attribute__((section(".user"), noinline))

static inline void system_call(unsigned long number, unsigned long argument) {
  register unsigned long x8 __asm__("x8") = number;
  register unsigned long x0 __asm__("x0") = argument;
  __asm__ volatile("svc #0" : : "r"(x8), "r"(x0) : "memory");
}

USER void add(volatile unsigned long *place) {
  system_call(FILL, (unsigned long)&place[1]);
  place[0] = place[1] + 2;
}

__attribute__((section(".user.start"))) void program(void) {
  volatile unsigned long *place = (volatile unsigned long *)PLACE;
  add(place);
  system_call(PRINT, place[0]);
  system_call(END, 0);
}
