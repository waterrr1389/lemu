// Started as a kernel: tells what a boot loader has passed on in registers and in the
// devicetree, reads the RAM disk as a text, and switches the machine off.
#include "board.h"

/// What a devicetree consists of, by the Devicetree Specification.
enum { MAGIC = 0xd00dfeed, BEGIN_NODE = 1, END_NODE = 2, PROPERTY = 3, END = 9 };

static const unsigned *bootargs, *initrd_start, *initrd_end;

static unsigned number(const unsigned *place) { return __builtin_bswap32(*place); }

/// Two numbers that are one address, which need not be aligned to 8 bytes.
static unsigned long address(const unsigned *place) {
  return (unsigned long)number(place) << 32 | number(place + 1);
}

static int same(const char *a, const char *b) {
  while (*a && *a == *b) a++, b++;
  return *a == *b;
}

/// Finds the properties of the node `/chosen`.
static void search(const char *tree) {
  const unsigned *header = (const unsigned *)tree;
  const unsigned *at = (const unsigned *)(tree + number(header + 2));
  const char *names = tree + number(header + 3);
  int depth = 0, chosen = 0;
  for (;;) {
    unsigned token = number(at++);
    if (token == BEGIN_NODE) {
      const char *name = (const char *)at;
      depth++;
      if (depth == 2) chosen = same(name, "chosen");
      unsigned length = 0;
      while (name[length++]) {}
      at += (length + 3) / 4;
    } else if (token == END_NODE) {
      depth--;
    } else if (token == PROPERTY) {
      unsigned length = number(at);
      const char *name = names + number(at + 1);
      at += 2;
      if (chosen && depth == 2) {
        if (same(name, "bootargs")) bootargs = at;
        if (same(name, "linux,initrd-start")) initrd_start = at;
        if (same(name, "linux,initrd-end")) initrd_end = at;
      }
      at += (length + 3) / 4;
    } else if (token == END) {
      return;
    }
  }
}

int main(const char *tree, unsigned long x1, unsigned long x2, unsigned long x3,
         unsigned long first_x1) {
  (void)x1; // The start of the program has used it.
  show("level", READ(CurrentEL) >> 2);
  show("masks", READ(DAIF));
  show("x1, x2 and x3", first_x1 | x2 | x3);
  show("x0 modulo 8", (unsigned long)tree % 8);
  show("magic", number((const unsigned *)tree));
  search(tree);
  print("bootargs = ");
  print(bootargs ? (const char *)bootargs : "none");
  put('\n');
  if (initrd_start && initrd_end) {
    const char *start = (const char *)address(initrd_start);
    const char *end = (const char *)address(initrd_end);
    show("initrd-start", (unsigned long)start);
    show("initrd-end", (unsigned long)end);
    while (start < end) put(*start++);
  } else {
    print("no RAM disk\n");
  }
  CALL("hvc #0", 0x84000008, 0); // SYSTEM_OFF
  print("still here\n");
  finish(1);
}
