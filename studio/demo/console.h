// The serial line of the machine that AM calls NEMU, and its timer.

#define SERIAL_DATA   (*(volatile unsigned char *)0xa00003f8)
#define SERIAL_STATUS (*(volatile unsigned char *)0xa00003fd)
#define TIME_LOW      (*(volatile unsigned *)0x0200bff8)
#define TIME_HIGH     (*(volatile unsigned *)0x0200bffc)
#define WAKE_LOW      (*(volatile unsigned *)0x02004000)
#define WAKE_HIGH     (*(volatile unsigned *)0x02004004)

#define TICKS_PER_MS 10000

#define NOINLINE __attribute__((noinline))

static inline unsigned long long now(void) {
  unsigned high, low;
  do {
    high = TIME_HIGH;
    low = TIME_LOW;
  } while (high != TIME_HIGH);
  return (unsigned long long)high << 32 | low;
}

// Sleeps instead of spinning. The timer ends the sleep without an interrupt,
// because interrupts stay disabled.
NOINLINE static void sleep_until(unsigned long long time) {
  WAKE_HIGH = -1u;
  WAKE_LOW = (unsigned)time;
  WAKE_HIGH = (unsigned)(time >> 32);
  asm volatile("csrs mie, %0" : : "r"(1 << 7));
  while (now() < time) asm volatile("wfi");
}

NOINLINE static void print_char(char c) {
  SERIAL_DATA = c;
}

NOINLINE static void print_text(const char *text) {
  while (*text) print_char(*text++);
}

NOINLINE static void print_number(int value) {
  unsigned rest = value;
  if (value < 0) {
    print_char('-');
    rest = -rest;
  }
  char digits[10];
  int count = 0;
  do digits[count++] = '0' + rest % 10;
  while (rest /= 10);
  while (count) print_char(digits[--count]);
}
