// Prints what arrives in capitals, up to a full stop, and ends with how many
// characters that were.
#include "board.h"

#define EMPTY (1 << 4)

int main(void) {
  // Without FIFOs, as after a reset: QEMU empties them when that changes.
  LCR_H = 3 << 5;
  CR = 0x301;
  for (int count = 0;; count++) {
    while (FR & EMPTY) {}
    char character = DR;
    if (character == '.') finish(count);
    put(character >= 'a' && character <= 'z' ? character - 32 : character);
  }
}
