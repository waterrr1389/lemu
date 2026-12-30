// Prints through a debugger in every way there is, and ends with a code.
#include "board.h"

int main(void) {
  static const char text[] = "a text for the debugger\n";
  // The parts have every length and alignment.
  for (unsigned i = 0; i < sizeof text; i += 3) CALL("hlt #0xf000", 0x04, (unsigned long)text + i);
  for (const char *at = text; *at; at++) CALL("hlt #0xf000", 0x03, (unsigned long)at);
  // Nothing is at these addresses.
  CALL("hlt #0xf000", 0x04, 0x60000000);
  CALL("hlt #0xf000", 0x03, 0x60000000);
  if (CALL("hlt #0xf000", 0x18, 0x60000000) != -1ul) finish(1);
  static unsigned long block[2] = {0x20026, 42};
  CALL("hlt #0xf000", 0x20, (unsigned long)block);
  finish(2);
}
