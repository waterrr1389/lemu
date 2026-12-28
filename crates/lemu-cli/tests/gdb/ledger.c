// What the debugger is tried on: money that is paid into two accounts, once a
// day, and a mistake. There are more days than `receipts` has room for, so the
// last ones are written over `limit`.

#define SERIAL (*(volatile char *)0x10000000)
#define DAYS 10

struct account {
  const char *owner;
  long balance;
  int deposits;
  struct account *next;
};

struct ledger {
  int receipts[8];
  long limit;
  long total;
};

struct account savings = {"savings", 0, 0, 0};
struct account wages = {"wages", 1000, 0, &savings};
struct ledger ledger = {.limit = 5000};
struct account *favourite = &wages;

// Whoever wants a program that does not end sets this before it does.
int endless;
long idle;

void deposit(struct account *account, int amount) {
  account->balance += amount;
  account->deposits++;
  ledger.total += amount;
}

int pay(struct account *account, int day) {
  int amount = day * 10;
  deposit(account, amount);
  return amount;
}

void print_number(long value) {
  if (value >= 10) print_number(value / 10);
  SERIAL = '0' + value % 10;
}

int main(void) {
  struct account *account = favourite;
  for (int day = 0; day < DAYS; day++) {
    int amount = pay(account, day + 1);
    ledger.receipts[day] = amount;
    account = account->next ? account->next : favourite;
  }
  print_number(ledger.total);
  SERIAL = '\n';
  while (endless) idle++;
  return ledger.total == 550 ? 0 : 1;
}
