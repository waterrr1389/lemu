// Three cores that count together with exclusive loads and stores, wait for each
// other by events, and interrupt each other. Whatever is printed comes in an order
// that does not depend on how fast each of them is.
#include "board.h"
#include "gic.h"
#include "cores.h"

enum { CORES = 3, ROUNDS = 1000, PING = 3, PONG = 4, SHARED = 63 };

unsigned long count;
unsigned lock;
long guarded;
/// Whose turn it is to go on.
volatile unsigned long stage;
volatile unsigned long interrupts;
/// The exception vectors of the first core, which the others use as well.
unsigned long vectors_of_all;

static void add(unsigned long *place, unsigned long value) {
  unsigned long old;
  unsigned failed;
  do {
    __asm__ volatile("ldxr %0, %2\n add %0, %0, %3\n stxr %w1, %0, %2"
                     : "=&r"(old), "=&r"(failed), "+Q"(*place) : "r"(value) : "memory");
  } while (failed);
}

static void acquire(void) {
  unsigned value;
  __asm__ volatile("  sevl\n"
                   "1: wfe\n"
                   "2: ldaxr %w0, %1\n"
                   "  cbnz %w0, 1b\n"
                   "  stxr %w0, %w2, %1\n"
                   "  cbnz %w0, 2b\n"
                   : "=&r"(value), "+Q"(lock) : "r"(1) : "memory");
}

static void release(void) {
  __asm__ volatile("stlr wzr, %0" : "=Q"(lock) : : "memory");
}

static void go_to(unsigned long next) {
  __asm__ volatile("dmb ish" : : : "memory");
  stage = next;
  __asm__ volatile("dsb ish\n sev" : : : "memory");
}

static void wait_for(unsigned long wanted) {
  while (stage != wanted) __asm__ volatile("wfe" : : : "memory");
  __asm__ volatile("dmb ish" : : : "memory");
}

static void listen(void) {
  GICC_PMR = 0xf8;
  GICC_CTLR = 1;
  GICD_ISENABLER(PING) = 1 << PING | 1 << PONG;
  UNMASK();
}

void handle_exception(struct frame *frame) {
  (void)frame;
  unsigned id = GICC_IAR;
  print("core ");
  print_hex(this_core());
  show(" is interrupted by", id);
  GICC_EOIR = id;
  // The answer goes to whoever asked.
  if ((id & 0x3ff) == PING) GICD_SGIR = 1 << (16 + (id >> 10 & 7)) | PONG;
  add((unsigned long *)&interrupts, 1);
  __asm__ volatile("dsb ish\n sev" : : : "memory");
}

static void wait_for_interrupts(unsigned long wanted) {
  while (interrupts != wanted) __asm__ volatile("wfe" : : : "memory");
}

static void work(void) {
  for (int i = 0; i < ROUNDS; i++) {
    add(&count, 1);
    acquire();
    guarded++;
    release();
  }
}

void core_main(void) {
  unsigned long core = this_core();
  WRITE(vbar_el1, vectors_of_all);
  wait_for(core);
  print("core ");
  print_hex(core);
  show(" begins at the level", READ(CurrentEL));
  show("with the masks", READ(daif));
  show("and the interrupts of", GICD_ITARGETSR(0));
  listen();
  go_to(core + 1);
  work();
  add(&count, 0x10000);
  __asm__ volatile("dsb ish\n sev" : : : "memory");
  // Once more after it was off, and then only to end the program.
  wait_for(10);
  if (core == 1) firmware(CPU_OFF, 0, 0, 0);
  wait_for(20);
  firmware(SYSTEM_OFF, 0, 0, 0);
  for (;;) {}
}

int main(void) {
  show("core 0 is on", firmware(AFFINITY_INFO, 0, 0, 0));
  show("core 1 is on", firmware(AFFINITY_INFO, 1, 0, 0));
  show("core 3 is on", firmware(AFFINITY_INFO, 3, 0, 0));
  show("has CPU_ON", firmware(0x8400000a, CPU_ON, 0, 0));
  show("has CPU_OFF", firmware(0x8400000a, CPU_OFF, 0, 0));
  show("has AFFINITY_INFO", firmware(0x8400000a, AFFINITY_INFO, 0, 0));
  show("has MIGRATE_INFO_TYPE", firmware(0x8400000a, 0x84000006, 0, 0));
  show("migrates", firmware(0x84000006, 0, 0, 0));
  show("starts core 0", start(0));
  show("starts core 3", start(3));
  show("starts core 256", start(256));
  GICD_ITARGETSR(SHARED) = 0x7;
  show("it goes to the cores", GICD_ITARGETSR(SHARED));
  GICD_CTLR = 1;
  vectors_of_all = READ(vbar_el1);
  listen();
  for (unsigned long core = 1; core < CORES; core++) show("starts", start(core));
  show("again", start(1));
  show("it is on", firmware(AFFINITY_INFO, 1, 0, 0));
  go_to(1);
  wait_for(CORES);
  work();
  while (count != 0x20000 + CORES * ROUNDS) __asm__ volatile("wfe" : : : "memory");
  show("counted", count);
  show("with the lock", guarded);

  for (unsigned long core = 1; core < CORES; core++) {
    unsigned long before = interrupts;
    GICD_SGIR = 1 << (16 + core) | PING;
    wait_for_interrupts(before + 2);
  }
  // An interrupt of a device goes to the core that is its target.
  GICD_ITARGETSR(SHARED) = 1 << 2;
  GICD_ICFGR(SHARED) |= 2u << 2 * (SHARED % 16);
  GICD_ISENABLER(SHARED) = 1u << SHARED % 32;
  unsigned long before = interrupts;
  GICD_ISPENDR(SHARED) = 1u << SHARED % 32;
  wait_for_interrupts(before + 1);

  go_to(10);
  while (firmware(AFFINITY_INFO, 1, 0, 0) == 0) {}
  show("core 1 is off", firmware(AFFINITY_INFO, 1, 0, 0));
  stage = 0;
  show("starts", start(1));
  go_to(1);
  wait_for(2);
  // Whichever core comes first ends the program.
  go_to(20);
  for (;;) __asm__ volatile("wfe");
}
