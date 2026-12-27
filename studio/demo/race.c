// Two tasks count to the same total, and lose a part of it.
//
// A timer switches between them. If it does so while one task has read the
// total but not written it back yet, what the other one adds meanwhile is lost.

#define OUTPUT_PORT (*(volatile unsigned char *)0x10000000)
#define TIME        (*(volatile unsigned *)0x0200bff8)
#define WAKE_LOW    (*(volatile unsigned *)0x02004000)
#define WAKE_HIGH   (*(volatile unsigned *)0x02004004)

#define NOINLINE __attribute__((noinline))
#define EACH     1000
#define SLICE    61

volatile unsigned total;
volatile unsigned finished[2];

// What switch.S pushes: x1 to x31 except for sp, and the place to go on.
#define SAVED 32
unsigned second_stack[256];
unsigned waiting;

extern void enter_switch(void);

// The other task's stack pointer goes in, the present one's is kept.
unsigned switch_task(unsigned stack) {
  unsigned next = waiting;
  waiting = stack;
  WAKE_LOW = TIME + SLICE;
  return next;
}

NOINLINE static void count(unsigned task) {
  for (int i = 0; i < EACH; i++) total = total + 1;
  finished[task] = 1;
}

static void second_task(void) {
  count(1);
  for (;;) asm volatile("wfi");
}

static void start_second_task(void) {
  unsigned *stack = second_stack + 256 - SAVED;
  stack[0] = (unsigned)second_task;
  waiting = (unsigned)stack;
  asm volatile("csrw mtvec, %0" : : "r"(enter_switch));
  WAKE_HIGH = 0;
  WAKE_LOW = TIME + SLICE;
  asm volatile("csrs mie, %0; csrsi mstatus, 8" : : "r"(1 << 7));
}

NOINLINE static void print_text(const char *text) {
  while (*text) OUTPUT_PORT = *text++;
}

NOINLINE static void print_number(unsigned value) {
  if (value >= 10) print_number(value / 10);
  OUTPUT_PORT = '0' + value % 10;
}

int main(void) {
  start_second_task();
  count(0);
  while (!finished[1]) {}
  asm volatile("csrci mstatus, 8");

  print_text("Two tasks counted to ");
  print_number(EACH);
  print_text(" each. Together that makes ");
  print_number(total);
  print_text(".\n");
  return total != 2 * EACH;
}
