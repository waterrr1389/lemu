// What the programs use of the board.

struct frame {
  unsigned long x[31], pc, state;
};

void finish(long code) __attribute__((noreturn));
void enter_user(void (*function)(void)) __attribute__((noreturn));

#define UART(offset) (*(volatile unsigned *)(0x09000000ul + (offset)))
#define DR UART(0x00)
#define FR UART(0x18)
#define IBRD UART(0x24)
#define FBRD UART(0x28)
#define LCR_H UART(0x2c)
#define CR UART(0x30)
#define IMSC UART(0x38)
#define RIS UART(0x3c)
#define ICR UART(0x44)

#define FULL (1 << 5)

#define READ(name) ({ unsigned long value; __asm__("mrs %0, " #name : "=r"(value)); value; })

static inline void put(char character) {
  while (FR & FULL) {}
  DR = character;
}

static inline void print(const char *text) {
  while (*text) put(*text++);
}

static inline void print_hex(unsigned long value) {
  int digit = 15;
  while (digit > 0 && value >> (4 * digit) == 0) digit--;
  for (; digit >= 0; digit--) put("0123456789abcdef"[value >> (4 * digit) & 15]);
}

static inline void show(const char *name, unsigned long value) {
  print(name);
  print(" = 0x");
  print_hex(value);
  put('\n');
}

/// An `HVC` or `HLT` with two arguments.
#define CALL(instruction, function, argument)                                       \
  ({                                                                                \
    register unsigned long x0 __asm__("x0") = (function);                           \
    register unsigned long x1 __asm__("x1") = (argument);                           \
    __asm__ volatile(instruction : "+r"(x0), "+r"(x1) : : "x2", "x3", "memory");    \
    x0;                                                                             \
  })
