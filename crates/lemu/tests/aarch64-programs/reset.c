// Asks the firmware to start the machine again.
#include "board.h"

int main(void) {
  print("once\n");
  CALL("hvc #0", 0x84000009, 0);
  finish(1);
}
