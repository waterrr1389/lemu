// Sets the serial line up as a driver does, finds out which one it is, and
// prints.
#include "board.h"

int main(void) {
  CR = 0;
  IBRD = 13;
  FBRD = 1;
  LCR_H = 7 << 4; // 8 bits, with FIFOs
  CR = 0x301;
  IMSC = 0;
  ICR = 0x7ff;
  print("Hello from EL");
  print_hex(READ(CurrentEL) >> 2);
  put('\n');
  unsigned long part = 0;
  for (int i = 7; i >= 0; i--) part = part << 8 | UART(0xfe0 + 4 * i);
  show("part", part);
  show("divisor", IBRD << 6 | FBRD);
  show("flags", FR);
  show("sent", RIS);
  ICR = 0x7ff;
  show("cleared", RIS);
  finish(0);
}
