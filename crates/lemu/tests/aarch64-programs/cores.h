// Starts the other cores and turns them off.

/// The functions of the firmware.
enum { CPU_OFF = 0x84000002, CPU_ON = 0xc4000003, AFFINITY_INFO = 0xc4000004, SYSTEM_OFF = 0x84000008 };

static inline long firmware(unsigned long function, unsigned long a, unsigned long b, unsigned long c) {
  register unsigned long x0 __asm__("x0") = function;
  register unsigned long x1 __asm__("x1") = a;
  register unsigned long x2 __asm__("x2") = b;
  register unsigned long x3 __asm__("x3") = c;
  __asm__ volatile("hvc #0" : "+r"(x0), "+r"(x1), "+r"(x2), "+r"(x3) : : "memory");
  return x0;
}

/// Where a core goes on that was started, with its stack pointer as the argument. It
/// calls `core_main`, which does not return.
void core_start(void);
void core_main(void) __attribute__((noreturn));
__asm__(".section .text\n"
        ".type core_start, @function\n"
        "core_start:\n"
        "  mov sp, x0\n"
        "  bl core_main\n"
        ".size core_start, . - core_start\n");

static char stacks[8][4096] __attribute__((aligned(16)));

static inline long start(unsigned long core) {
  return firmware(CPU_ON, core, (unsigned long)core_start, (unsigned long)stacks[core + 1]);
}

static inline unsigned long this_core(void) { return READ(mpidr_el1) & 0xff; }
