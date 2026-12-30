// A small system with one process, which asks it for everything by `svc`: to
// print, to keep a sum, and to end. The process counts wrong once.
#include "board.h"

enum { WRITE, ADD, EXIT };

long sum;

static long system_call(long number, long argument) {
  register long x8 __asm__("x8") = number;
  register long x0 __asm__("x0") = argument;
  __asm__ volatile("svc #0" : "+r"(x0) : "r"(x8) : "memory");
  return x0;
}

__attribute__((noinline)) long add(long amount) {
  sum += amount;
  return sum;
}

void handle_exception(struct frame *frame) {
  if (READ(esr_el1) >> 26 != 0x15) finish(98);
  long argument = frame->x[0];
  switch (frame->x[8]) {
  case WRITE:
    put(argument);
    break;
  case ADD:
    frame->x[0] = add(argument);
    break;
  default:
    finish(argument);
  }
}

__attribute__((noinline)) void print_number(long value) {
  if (value >= 10) print_number(value / 10);
  system_call(WRITE, '0' + value % 10);
}

__attribute__((noinline)) long square(long n) {
  long result = 0;
  for (long i = 0; i < n; i++) result += n;
  return n == 3 ? result + 1 : result;
}

void process(void) {
  long total = 0;
  for (long n = 1; n <= 4; n++) {
    total = system_call(ADD, square(n));
    print_number(total);
    system_call(WRITE, n < 4 ? ' ' : '\n');
  }
  system_call(EXIT, total);
}

int main(void) {
  enter_user(process);
}
