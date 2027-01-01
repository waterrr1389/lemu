// Computes with arrays of doubles, singles and integers in loops that the compiler
// turns into vector code, and prints the results as decimal numbers and as bits.
#include "board.h"
#include "vectors.h"

#define SIZE 8
#define COUNT 16

typedef double matrix[SIZE][SIZE];

// These are not static, so that the compiler knows nothing of their arguments and
// leaves the loops as they are.
#define LOOPS __attribute__((noinline))

LOOPS void multiply(double (*restrict product)[SIZE], const matrix left,
                    const matrix right) {
  for (int i = 0; i < SIZE; i++) {
    for (int j = 0; j < SIZE; j++) product[i][j] = 0;
    for (int k = 0; k < SIZE; k++) {
      for (int j = 0; j < SIZE; j++) product[i][j] += left[i][k] * right[k][j];
    }
  }
}

LOOPS void take_roots(float *restrict roots, const float *values) {
  for (int i = 0; i < COUNT; i++) roots[i] = __builtin_sqrtf(values[i]);
}

LOOPS void to_singles(float *restrict singles, const int *integers,
                      const unsigned *naturals) {
  for (int i = 0; i < COUNT; i++) singles[i] = (float)integers[i] / 7;
  for (int i = 0; i < COUNT; i++) singles[COUNT + i] = (float)naturals[i];
}

LOOPS void to_integers(int *restrict integers, unsigned *restrict naturals,
                       const float *singles) {
  for (int i = 0; i < COUNT; i++) integers[i] = (int)singles[i];
  for (int i = 0; i < COUNT; i++) naturals[i] = (unsigned)singles[COUNT + i];
}

static void print_decimal(long value) {
  char digits[20];
  int count = 0;
  unsigned long rest = value;
  if (value < 0) {
    put('-');
    rest = -rest;
  }
  do digits[count++] = '0' + rest % 10;
  while (rest /= 10);
  while (count > 0) put(digits[--count]);
}

/// With three digits behind the point, for magnitudes that are not large.
static void print_number(double value) {
  long thousandths = value * 1000 + (value < 0 ? -0.5 : 0.5);
  if (thousandths < 0) {
    put('-');
    thousandths = -thousandths;
  }
  print_decimal(thousandths / 1000);
  put('.');
  thousandths %= 1000;
  put('0' + thousandths / 100);
  put('0' + thousandths / 10 % 10);
  put('0' + thousandths % 10);
}

static unsigned single_bits(float value) {
  unsigned bits;
  __builtin_memcpy(&bits, &value, sizeof bits);
  return bits;
}

static unsigned long double_bits(double value) {
  unsigned long bits;
  __builtin_memcpy(&bits, &value, sizeof bits);
  return bits;
}

static matrix left, right, product;
static float values[COUNT], roots[COUNT], singles[2 * COUNT];
static int integers[COUNT];
static unsigned naturals[COUNT];

__attribute__((noinline)) static void work(void) {
  for (int i = 0; i < SIZE; i++) {
    for (int j = 0; j < SIZE; j++) {
      left[i][j] = (i + 1) / (double)(j + 3);
      right[i][j] = i == j ? -0.75 : 0.1 * (i - j);
    }
  }
  multiply(product, left, right);
  print("product:\n");
  unsigned long all = 0;
  for (int i = 0; i < SIZE; i++) {
    for (int j = 0; j < SIZE; j++) {
      if (j > 0) put(' ');
      print_number(product[i][j]);
      all = (all << 7 | all >> 57) ^ double_bits(product[i][j]);
    }
    put('\n');
  }
  show("bits", all);

  for (int i = 0; i < COUNT; i++) values[i] = i * i * 0.5f + i;
  take_roots(roots, values);
  print("roots:\n");
  for (int i = 0; i < COUNT; i++) {
    print_number(roots[i]);
    show("", single_bits(roots[i]));
  }

  for (int i = 0; i < COUNT; i++) {
    integers[i] = (i - 8) * 123456789;
    // None rounds to 2^32, which an unsigned integer cannot be.
    naturals[i] = 0xffffff00u - i * 0x01234567u;
  }
  to_singles(singles, integers, naturals);
  to_integers(integers, naturals, singles);
  print("conversions:\n");
  for (int i = 0; i < COUNT; i++) {
    print_hex(single_bits(singles[i]));
    put(' ');
    print_decimal(integers[i]);
    put(' ');
    print_hex(single_bits(singles[COUNT + i]));
    put(' ');
    print_decimal(naturals[i]);
    put('\n');
  }
}

int main(void) {
  allow_vectors();
  translate();
  work();
  finish(0);
}
