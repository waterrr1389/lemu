// Asks the firmware what it has, and then to switch the machine off.
#include "board.h"

int main(void) {
  show("version", CALL("hvc #0", 0x84000000, 0));
  show("version by another number", CALL("hvc #0x1234", 0x84000000, 0));
  show("has PSCI_VERSION", CALL("hvc #0", 0x8400000a, 0x84000000));
  show("has SYSTEM_OFF", CALL("hvc #0", 0x8400000a, 0x84000008));
  show("has SYSTEM_RESET", CALL("hvc #0", 0x8400000a, 0x84000009));
  show("has PSCI_FEATURES", CALL("hvc #0", 0x8400000a, 0x8400000a));
  show("has what nobody defined", CALL("hvc #0", 0x8400000a, 0x84000099));
  show("undefined", CALL("hvc #0", 0x84000099, 0));
  show("no function", CALL("hvc #0", 0x12345678, 0));
  show("of a vendor", CALL("hvc #0", 0xc2000000, 0));
  show("level", READ(CurrentEL));
  CALL("hvc #0", 0x84000008, 0);
  print("still here\n");
  finish(1);
}
