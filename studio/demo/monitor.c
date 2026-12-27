// A sensor monitor for a bare RV32IM machine.
//
// The sensor sends fixed-length frames of words: how many samples are valid,
// SLOTS sample slots, and a timestamp. A final word tells how many samples the
// sensor itself saw above the limit, so that the monitor can check its work.

#define INPUT_PORT  (*(volatile unsigned *)0x10000000)
#define OUTPUT_PORT (*(volatile unsigned char *)0x10000000)

#define ROUNDS   12
#define SLOTS    8
#define NOINLINE __attribute__((noinline))

unsigned used;
unsigned window[SLOTS];
unsigned limit;
unsigned alarms;

NOINLINE static unsigned read_input(void) {
  return INPUT_PORT;
}

NOINLINE static void print_char(char c) {
  OUTPUT_PORT = c;
}

NOINLINE static void print_text(const char *text) {
  while (*text) print_char(*text++);
}

NOINLINE static void print_number(unsigned value) {
  if (value >= 10) print_number(value / 10);
  print_char('0' + value % 10);
}

// The bug: nothing checks that the window has room for another sample.
NOINLINE static void push_sample(unsigned sample) {
  window[used] = sample;
  used++;
}

NOINLINE static void read_frame(void) {
  unsigned count = read_input();
  used = 0;
  for (unsigned i = 0; i < SLOTS + 1; i++) {
    unsigned word = read_input();
    if (i < count) push_sample(word);
  }
}

NOINLINE static void swap(unsigned *a, unsigned *b) {
  unsigned old = *a;
  *a = *b;
  *b = old;
}

NOINLINE static void sort_window(void) {
  for (unsigned i = 1; i < used; i++)
    for (unsigned j = i; j > 0 && window[j - 1] > window[j]; j--)
      swap(&window[j - 1], &window[j]);
}

NOINLINE static unsigned median(void) {
  return window[used / 2];
}

NOINLINE static unsigned count_alarms(void) {
  unsigned count = 0;
  for (unsigned i = 0; i < used; i++)
    if (window[i] > limit) count++;
  return count;
}

NOINLINE static void report(unsigned round, unsigned middle, unsigned count) {
  print_text("round ");
  print_number(round);
  print_text(": median ");
  print_number(middle);
  print_text(", alarms ");
  print_number(count);
  print_char('\n');
}

int main(void) {
  limit = read_input();
  for (unsigned round = 1; round <= ROUNDS; round++) {
    read_frame();
    sort_window();
    unsigned count = count_alarms();
    alarms += count;
    report(round, median(), count);
  }
  if (alarms != read_input()) {
    print_text("self-check failed\n");
    return 1;
  }
  print_text("self-check passed\n");
  return 0;
}
