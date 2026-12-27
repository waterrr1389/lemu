// A small operating system: tasks that take turns, a shell on the serial line,
// and a bug. `rename` does not check how long the new name is.

#include "machine.h"

#define SLICE (10 * MILLISECOND)
#define TASKS 3

struct task {
  char name[8];
  struct task *next;   // the ring of tasks that take turns
  u32 *context;        // saved registers, while it is not running
  u32 slices;
  u32 stack[1024];
};

struct task tasks[TASKS];
struct task *current;
u32 uptime;            // in slices
volatile u32 primes_found;
volatile u32 primes_limit;

extern void trap_entry(void);
extern void resume(void);
extern void halt(void);

static void put(char c) { SERIAL_DATA = c; }

static void print(const char *text) {
  while (*text) put(*text++);
}

static void print_number(u32 value) {
  if (value >= 10) print_number(value / 10);
  put('0' + value % 10);
}

static void print_hex(u32 value) {
  print("0x");
  for (int shift = 28; shift >= 0; shift -= 4) put("0123456789abcdef"[value >> shift & 15]);
}

static void panic(u32 *context, u32 cause) {
  print("\n\nkernel panic: exception ");
  print_number(cause);
  print(" at ");
  print_hex(context[0]);
  print(", address ");
  print_hex(read_csr(mtval));
  print("\n");
  __asm__ volatile("li a0, 1\n j halt");
}

static void schedule(void) {
  current->slices++;
  current = current->next;
}

// Called with the registers of the interrupted task. Returns those of the task
// that continues.
u32 *trap(u32 *context) {
  u32 cause = read_csr(mcause);
  if (!(cause >> 31)) panic(context, cause);
  uptime++;
  current->context = context;
  schedule();
  set_timer(SLICE);
  return current->context;
}

static char read_char(void) {
  while (!(SERIAL_STATUS & 1)) wait_for_interrupt();
  return SERIAL_DATA;
}

static void read_line(char *line, u32 size) {
  u32 length = 0;
  for (;;) {
    char c = read_char();
    if (c == '\r' || c == '\n') break;
    if (c == '\b' || c == 127) {
      if (length > 0) {
        length--;
        print("\b \b");
      }
    } else if (c >= ' ' && length < size - 1) {
      line[length++] = c;
      put(c);
    }
  }
  line[length] = 0;
  put('\n');
}

static int equal(const char *a, const char *b) {
  while (*a && *a == *b) a++, b++;
  return *a == *b;
}

// Splits at the first space and returns the rest.
static char *split(char *text) {
  while (*text && *text != ' ') text++;
  if (*text) *text++ = 0;
  return text;
}

static u32 parse(const char *text) {
  u32 value = 0;
  while (*text >= '0' && *text <= '9') value = value * 10 + (*text++ - '0');
  return value;
}

static void list_tasks(void) {
  print("  id  slices  name\n");
  for (u32 i = 0; i < TASKS; i++) {
    print("   ");
    print_number(i);
    print("  ");
    for (u32 rest = tasks[i].slices, width = 100000; width > 1 && rest < width; width /= 10) put(' ');
    print_number(tasks[i].slices);
    print("  ");
    print(tasks[i].name);
    put('\n');
  }
}

// Kept as a function of its own, to be found by name.
__attribute__((noinline)) static void rename(struct task *task, const char *name) {
  char *to = task->name;
  while ((*to++ = *name++)) {
  }
}

static void execute(char *line) {
  char *argument = split(line);
  if (equal(line, "")) {
  } else if (equal(line, "help")) {
    print("  ps                 list the tasks\n"
          "  rename <id> <name> give a task another name (up to 7 letters)\n"
          "  primes <limit>     count primes in the background\n"
          "  uptime             time since the start\n"
          "  echo <text>        print the text\n"
          "  halt               stop the machine\n");
  } else if (equal(line, "ps")) {
    list_tasks();
  } else if (equal(line, "rename")) {
    char *name = split(argument);
    u32 id = parse(argument);
    if (id < TASKS && *name) rename(&tasks[id], name);
    else print("rename: which task, and to what?\n");
  } else if (equal(line, "primes")) {
    u32 limit = parse(argument);
    primes_limit = limit ? limit : 20000;
  } else if (equal(line, "uptime")) {
    print_number(uptime / 100);
    print(" seconds\n");
  } else if (equal(line, "echo")) {
    print(argument);
    put('\n');
  } else if (equal(line, "halt")) {
    print("bye\n");
    __asm__ volatile("li a0, 0\n j halt");
  } else {
    print(line);
    print(": unknown command, try help\n");
  }
}

static void shell(void) {
  static char line[64];
  print("\nA small system. Three tasks take turns every 10 ms.\n"
        "Type help, or make it panic: rename 1 primefinder\n\n");
  for (;;) {
    print("> ");
    read_line(line, sizeof line);
    execute(line);
  }
}

static int is_prime(u32 n) {
  for (u32 d = 2; d * d <= n; d++)
    if (n % d == 0) return 0;
  return n > 1;
}

static void counter(void) {
  for (;;) {
    u32 limit = primes_limit;
    if (!limit) {
      wait_for_interrupt();
      continue;
    }
    primes_limit = 0;
    primes_found = 0;
    for (u32 n = 0; n < limit; n++) primes_found += is_prime(n);
    print("\n[");
    print_number(primes_found);
    print(" primes below ");
    print_number(limit);
    print("]\n> ");
  }
}

static void idle(void) {
  for (;;) wait_for_interrupt();
}

static void create(u32 id, const char *name, void (*entry)(void)) {
  struct task *task = &tasks[id];
  rename(task, name);
  task->next = &tasks[(id + 1) % TASKS];
  task->context = task->stack + 1024 - 32;
  task->context[0] = (u32)entry;
}

int main(void) {
  create(0, "shell", shell);
  create(1, "primes", counter);
  create(2, "idle", idle);
  write_csr(mtvec, trap_entry);
  write_csr(mie, 1 << 7);
  set_timer(SLICE);
  current = &tasks[0];
  __asm__ volatile("mv sp, %0\n j resume" ::"r"(current->context));
  return 0;
}
