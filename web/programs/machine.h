// The machine both programs run on: that of NEMU, with a timer.

typedef unsigned u32;
typedef unsigned char u8;

#define REG8(addr)  (*(volatile u8 *)(addr))
#define REG32(addr) (*(volatile u32 *)(addr))

#define SERIAL_DATA    REG8(0xa00003f8)
#define SERIAL_STATUS  REG8(0xa00003fd)
#define KEYBOARD       REG32(0xa0000060)
#define SCREEN_SYNC    REG32(0xa0000104)
#define FRAME_BUFFER   ((volatile u32 *)0xa1000000)
#define TIMER_COMPARE  0x02004000
#define TIME           REG32(0x0200bff8)
#define TIME_HIGH      REG32(0x0200bffc)

// The clock runs at 10 MHz.
#define MILLISECOND 10000u

#define WIDTH  400
#define HEIGHT 300

#define write_csr(name, value) __asm__ volatile("csrw " #name ", %0" ::"r"(value))
#define read_csr(name) ({ u32 v; __asm__ volatile("csrr %0, " #name : "=r"(v)); v; })
#define wait_for_interrupt() __asm__ volatile("wfi")

static inline void set_timer(u32 ticks_from_now) {
  u32 low = TIME;
  u32 high = TIME_HIGH + (low + ticks_from_now < low);
  // The upper half first, so that the timer does not go off in between.
  REG32(TIMER_COMPARE + 4) = 0xffffffff;
  REG32(TIMER_COMPARE) = low + ticks_from_now;
  REG32(TIMER_COMPARE + 4) = high;
}
