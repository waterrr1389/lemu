// Fills and copies memory at several lengths and alignments, and prints a checksum of
// all bytes after each, so that a byte that is wrong, or is written outside, shows.
#include "board.h"
#include "vectors.h"

// The compiler makes calls of these two where the source has none. Inside them it must
// not see that they are what it knows by these names.
#define OWN __attribute__((noinline, no_builtin))

OWN void *memset(void *to, int value, unsigned long length) {
  unsigned char *bytes = to;
  for (unsigned long i = 0; i < length; i++) bytes[i] = value;
  return to;
}

OWN void *memcpy(void *restrict to, const void *restrict from, unsigned long length) {
  unsigned char *bytes = to;
  const unsigned char *others = from;
  for (unsigned long i = 0; i < length; i++) bytes[i] = others[i];
  return to;
}

#define SIZE 512

static unsigned char from[SIZE], to[SIZE];

/// The checksum of Fletcher with 32 bits, which depends on the order of the bytes.
static unsigned checksum(const unsigned char *bytes, unsigned long length) {
  unsigned first = 0, second = 0;
  for (unsigned long i = 0; i < length; i++) {
    first = (first + bytes[i]) % 65535;
    second = (second + first) % 65535;
  }
  return second << 16 | first;
}

static void tell(const char *name, unsigned long length, unsigned long place) {
  print(name);
  print(" of 0x");
  print_hex(length);
  print(" at 0x");
  print_hex(place);
  show("", checksum(to, SIZE));
}

__attribute__((noinline)) static void work(void) {
  static const unsigned short lengths[] = {0, 1, 7, 15, 16, 31, 64, 100, 257, 400};
  static const unsigned char places[] = {0, 1, 8, 13};
  for (unsigned i = 0; i < SIZE; i++) from[i] = i * 7 + (i >> 5);
  for (unsigned i = 0; i < sizeof lengths / sizeof *lengths; i++) {
    for (unsigned j = 0; j < sizeof places; j++) {
      memset(&to[places[j]], 0x5a + i + j, lengths[i]);
      tell("fill", lengths[i], places[j]);
      memcpy(&to[places[j]], &from[places[3 - j]], lengths[i]);
      tell("copy", lengths[i], places[j]);
    }
  }
}

int main(void) {
  allow_vectors();
  translate();
  work();
  finish(0);
}
