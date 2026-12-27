// A calculator for whole numbers that is typed to.
//
//   sum     = product { ("+" | "-") product }
//   product = factor { ("*" | "/") factor }
//   factor  = number | "-" factor | "(" sum ")"

#include "console.h"

char line[80];
const char *next;
const char *problem;

NOINLINE static char read_char(void) {
  while (!(SERIAL_STATUS & 1)) sleep_until(now() + 10 * TICKS_PER_MS);
  return SERIAL_DATA;
}

NOINLINE static void read_line(void) {
  unsigned length = 0;
  for (;;) {
    char c = read_char();
    if (c == '\n' || c == '\r') break;
    if (c == 0x7f || c == '\b') {
      if (!length) continue;
      length--;
      print_text("\b \b");
    } else if (c >= ' ' && length < sizeof line - 1) {
      line[length++] = c;
      print_char(c);
    }
  }
  line[length] = 0;
  print_char('\n');
}

static char peek(void) {
  while (*next == ' ') next++;
  return *next;
}

static int accept(char c) {
  if (peek() != c) return 0;
  next++;
  return 1;
}

static int sum(void);

NOINLINE static int factor(void) {
  if (accept('-')) return -(unsigned)factor();
  if (accept('(')) {
    int value = sum();
    if (!accept(')') && !problem) problem = "a ) is missing";
    return value;
  }
  if (peek() < '0' || peek() > '9') {
    if (!problem) problem = "a number is missing";
    return 0;
  }
  unsigned value = 0;
  while (*next >= '0' && *next <= '9') value = value * 10 + (*next++ - '0');
  return value;
}

NOINLINE static int product(void) {
  int value = factor();
  for (;;) {
    if (accept('*')) {
      value = (unsigned)value * (unsigned)factor();
    } else if (accept('/')) {
      int by = factor();
      if (by) {
        value /= by;
      } else if (!problem) {
        problem = "division by zero";
      }
    } else {
      return value;
    }
  }
}

NOINLINE static int sum(void) {
  int value = product();
  for (;;) {
    if (accept('+')) value = (unsigned)value + (unsigned)product();
    else if (accept('-')) value = (unsigned)value - (unsigned)product();
    else return value;
  }
}

int main(void) {
  print_text("Type something like 2 * (3 + 4). An empty line ends this.\n");
  for (;;) {
    print_text("> ");
    read_line();
    next = line;
    problem = 0;
    if (!peek()) return 0;
    int value = sum();
    if (peek() && !problem) problem = "something is left over";
    if (problem) print_text(problem);
    else print_number(value);
    print_char('\n');
  }
}
