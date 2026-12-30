// Interrupted by both timers and by two shared peripheral interrupts, that of the
// serial line and one that the program makes itself. Each handler asks for the next
// interrupt, so that their order does not depend on how fast the machine is.
#include "board.h"

#define GICD(offset) (*(volatile unsigned *)(0x08000000ul + (offset)))
#define GICD_CTLR GICD(0x000)
#define GICD_ISENABLER(id) GICD(0x100 + (id) / 32 * 4)
#define GICD_ISPENDR(id) GICD(0x200 + (id) / 32 * 4)
#define GICD_IPRIORITYR(id) (*(volatile unsigned char *)(0x08000400ul + (id)))
#define GICD_ICFGR(id) GICD(0xc00 + (id) / 16 * 4)
#define GICC(offset) (*(volatile unsigned *)(0x08010000ul + (offset)))
#define GICC_CTLR GICC(0x00)
#define GICC_PMR GICC(0x04)
#define GICC_IAR GICC(0x0c)
#define GICC_EOIR GICC(0x10)
#define GICC_RPR GICC(0x14)

#define WRITE(name, value) __asm__ volatile("msr " #name ", %0\n isb" : : "r"((unsigned long)(value)))
/// For registers that change by themselves, which `READ` may read too early.
#define LOOK(name) ({ unsigned long value; __asm__ volatile("isb\n mrs %0, " #name : "=r"(value)); value; })
#define MASK() __asm__ volatile("msr daifset, #2" : : : "memory")
#define UNMASK() __asm__ volatile("msr daifclr, #2\n isb" : : : "memory")

/// The interrupts, and an SPI that no device uses.
enum { VIRTUAL = 27, PHYSICAL = 30, SERIAL = 33, OWN = 63 };
/// In IMSC: a character was sent.
enum { SENT = 1 << 5 };

volatile long rounds;
unsigned long early;

static void set_up(unsigned id, unsigned priority) {
  GICD_IPRIORITYR(id) = priority;
  GICD_ISENABLER(id) = 1u << id % 32;
}

void handle_exception(struct frame *frame) {
  (void)frame;
  unsigned id = GICC_IAR;
  print("interrupt ");
  print_hex(id);
  show(" with the priority", GICC_RPR);
  switch (id) {
  case PHYSICAL:
    early += LOOK(cntpct_el0) < LOOK(cntp_cval_el0);
    WRITE(cntp_ctl_el0, 0);
    // A more important one comes at once when it can.
    GICD_ISPENDR(OWN) = 1u << OWN % 32;
    print("not yet\n");
    UNMASK();
    __asm__ volatile("nop");
    MASK();
    print("back in the first\n");
    WRITE(cntv_tval_el0, READ(cntfrq_el0) / 1000);
    WRITE(cntv_ctl_el0, 1);
    break;
  case VIRTUAL:
    early += LOOK(cntvct_el0) < LOOK(cntv_cval_el0);
    // It goes on asking, until its time is in the future again.
    WRITE(cntv_tval_el0, READ(cntfrq_el0));
    IMSC = SENT;
    break;
  case SERIAL:
    IMSC = 0;
    rounds++;
    break;
  case OWN:
    break;
  default:
    finish(97);
  }
  GICC_EOIR = id;
}

int main(void) {
  GICD_ICFGR(OWN) |= 2u << 2 * (OWN % 16);
  set_up(PHYSICAL, 0xa0);
  set_up(VIRTUAL, 0xa0);
  set_up(SERIAL, 0x80);
  set_up(OWN, 0x40);
  GICD_CTLR = 1;
  GICC_CTLR = 1;
  UNMASK();
  while (rounds < 3) {
    long before = rounds;
    print("waiting\n");
    // Nothing comes before the mask of the interface allows it.
    GICC_PMR = 0x80;
    WRITE(cntp_cval_el0, LOOK(cntpct_el0) + READ(cntfrq_el0) / 1000);
    WRITE(cntp_ctl_el0, 1);
    while (!(LOOK(cntp_ctl_el0) & 4)) {}
    print("late\n");
    GICC_PMR = 0xf8;
    while (rounds == before) {
      MASK();
      if (rounds == before) __asm__ volatile("wfi");
      UNMASK();
    }
  }
  show("early", early);
  finish(0);
}
