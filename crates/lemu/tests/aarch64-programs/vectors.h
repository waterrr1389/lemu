// What the programs need that use vector registers, besides board.h: permission to
// use them, and Normal memory. Without translation RAM is Device memory, where an
// access that is not aligned is a fault, and compiled vector code makes such accesses.

// AttrIndx selects a byte of MAIR_EL1: Normal memory, and a device.
#define VALID 1
#define DEVICE (1 << 2)
#define ACCESSED (1 << 10)
#define PXN (1ul << 53)
#define UXN (1ul << 54)

/// Until this has been done a vector instruction is an exception. So whoever calls it
/// leaves the work to functions that are not inlined.
static inline void allow_vectors(void) {
  __asm__ volatile("msr cpacr_el1, %0\n isb" : : "r"(3ul << 20));
}

/// Turns on translation: every address stays what it is, devices are below 1 GiB and
/// RAM is above.
__attribute__((noinline)) static void translate(void) {
  static unsigned long first[512] __attribute__((aligned(4096)));
  first[0] = PXN | UXN | ACCESSED | DEVICE | VALID;
  first[1] = 0x40000000 | UXN | ACCESSED | VALID;
  __asm__ volatile(
    "msr mair_el1, %0\n msr tcr_el1, %1\n msr ttbr0_el1, %2\n isb\n"
    "mrs x9, sctlr_el1\n orr x9, x9, #1\n msr sctlr_el1, x9\n isb"
    // 39 bits of addresses in the lower half, and none in the upper one.
    : : "r"(0x00fful), "r"(1ul << 32 | 1 << 23 | 25 << 16 | 25), "r"(first) : "x9", "memory");
}
