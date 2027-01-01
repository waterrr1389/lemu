// Allows vector registers and copies twice by way of V0, which keeps what the first
// copy left in it until the second one.
#include "board.h"

void copy(void *to, const void *from);

// Without translation memory is Device memory, where a Q register needs 16 bytes of
// alignment. Each half differs from every other one, and none is 0.
_Alignas(16) const unsigned long first[2] = {0x1122334455667788, 0x99aabbccddeeff00};
_Alignas(16) const unsigned long second[2] = {0x0123456789abcdef, 0xfedcba9876543210};
_Alignas(16) unsigned long copied[2];

int main(void) {
  __asm__ volatile("msr cpacr_el1, %0\n isb" : : "r"(3ul << 20));
  copy(copied, first);
  show("low", copied[0]);
  show("high", copied[1]);
  copy(copied, second);
  show("low", copied[0]);
  show("high", copied[1]);
  finish(0);
}
