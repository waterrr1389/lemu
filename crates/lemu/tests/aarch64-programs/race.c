// Two cores put money into one account, and forget that the other one may do so
// between their load and their store.
#include "board.h"
#include "cores.h"

enum { ROUNDS = 3 };

volatile long balance;
unsigned long done;

__attribute__((noinline)) void deposit(long amount) {
  long before = balance;
  balance = before + amount;
}

__attribute__((noinline)) void wrong(long found) {
  show("the balance is", found);
  finish(1);
}

static void work(void) {
  for (int i = 0; i < ROUNDS; i++) deposit(1);
}

void core_main(void) {
  work();
  __asm__ volatile("stlr %1, %0\n dsb ish\n sev" : "=Q"(done) : "r"(1ul) : "memory");
  firmware(CPU_OFF, 0, 0, 0);
  for (;;) {}
}

int main(void) {
  if (start(1)) finish(2);
  work();
  unsigned long other;
  do {
    __asm__ volatile("wfe\n ldar %0, %1" : "=r"(other) : "Q"(done) : "memory");
  } while (!other);
  if (balance != 2 * ROUNDS) wrong(balance);
  finish(0);
}
