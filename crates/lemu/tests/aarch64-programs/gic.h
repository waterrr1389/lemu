// The GICv2 of the board, and system registers that change by themselves.

#define GICD(offset) (*(volatile unsigned *)(0x08000000ul + (offset)))
#define GICD_CTLR GICD(0x000)
#define GICD_ISENABLER(id) GICD(0x100 + (id) / 32 * 4)
#define GICD_ISPENDR(id) GICD(0x200 + (id) / 32 * 4)
#define GICD_IPRIORITYR(id) (*(volatile unsigned char *)(0x08000400ul + (id)))
#define GICD_ITARGETSR(id) (*(volatile unsigned char *)(0x08000800ul + (id)))
#define GICD_ICFGR(id) GICD(0xc00 + (id) / 16 * 4)
#define GICD_SGIR GICD(0xf00)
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
