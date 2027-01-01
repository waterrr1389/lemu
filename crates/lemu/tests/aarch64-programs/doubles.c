// Prints doubles as decimal numbers, with a fixed number of digits and with an
// exponent. The digits come from arithmetic with doubles, so the last ones may differ
// from those of a library that computes with more bits, but not between machines.
#include "board.h"
#include "vectors.h"

static unsigned long bits(double value) {
  unsigned long bits;
  __builtin_memcpy(&bits, &value, sizeof bits);
  return bits;
}

static void print_digits(unsigned long value, int least) {
  char digits[20];
  int count = 0;
  do {
    digits[count++] = '0' + value % 10;
    value /= 10;
  } while (value != 0 || count < least);
  while (count > 0) put(digits[--count]);
}

/// Prints the sign, and the whole of what is not a finite number.
static int print_special(double value) {
  if (value != value) {
    print("nan");
    return 1;
  }
  if (bits(value) >> 63) put('-');
  if (__builtin_fabs(value) > 0x1.fffffffffffffp+1023) {
    print("inf");
    return 1;
  }
  return 0;
}

/// For magnitudes below 2^63, with six digits behind the point.
static void print_fixed(double value) {
  if (print_special(value)) return;
  value = __builtin_fabs(value);
  unsigned long whole = value;
  unsigned long part = (value - whole) * 1e6 + 0.5;
  if (part == 1000000) {
    whole++;
    part = 0;
  }
  print_digits(whole, 1);
  put('.');
  print_digits(part, 6);
}

/// With one digit in front of the point and 15 behind it.
static void print_exponent(double value) {
  if (print_special(value)) return;
  value = __builtin_fabs(value);
  int exponent = 0;
  if (value != 0) {
    // Large steps first: each one rounds.
    static const double powers[] = {1e1, 1e2, 1e4, 1e8, 1e16, 1e32, 1e64, 1e128, 1e256};
    for (int i = 8; i >= 0; i--) {
      if (value >= powers[i]) {
        value /= powers[i];
        exponent += 1 << i;
      }
    }
    for (int i = 8; i >= 0; i--) {
      if (value * powers[i] < 10) {
        value *= powers[i];
        exponent -= 1 << i;
      }
    }
  }
  unsigned long digits = value * 1e15 + 0.5;
  if (digits >= 10000000000000000) {
    digits /= 10;
    exponent++;
  }
  print_digits(digits / 1000000000000000, 1);
  put('.');
  print_digits(digits % 1000000000000000, 15);
  put('e');
  put(exponent < 0 ? '-' : '+');
  print_digits(exponent < 0 ? -exponent : exponent, 2);
}

__attribute__((noinline)) static void work(void) {
  // Numbers that the compiler does not know, so that it does not compute with them.
  static const volatile double numbers[] = {
    0.0, -0.0, 1.0, -1.5, 0.1, 2.0 / 3, 0.9999996, 3.141592653589793, -2718.281828459045,
    123456789.125, 9007199254740993.0, -4e18, 1e-5, 1e22, 6.02214076e23, -1.602176634e-19,
    1.7976931348623157e308, 2.2250738585072014e-308, 1e-310, -4.9406564584124654e-324,
    __builtin_inf(), -__builtin_inf(), __builtin_nan(""),
  };
  for (unsigned i = 0; i < sizeof numbers / sizeof *numbers; i++) {
    double value = numbers[i];
    print_hex(bits(value));
    print(": ");
    if (!(__builtin_fabs(value) < 0x1p63) && value - value == 0) {
      print("large");
    } else {
      print_fixed(value);
    }
    print(", ");
    print_exponent(value);
    put('\n');
  }
  double sum = 0;
  for (int i = 1; i <= 1000; i++) sum += 1 / ((double)i * i);
  print("sum: ");
  print_fixed(sum);
  print(", ");
  print_exponent(sum);
  put('\n');
}

int main(void) {
  allow_vectors();
  translate();
  work();
  finish(0);
}
