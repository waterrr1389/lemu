// Functions that a debugger calls: their arguments and results take every way
// there is, in registers of both kinds, on the stack and by reference.

struct pair {
  long first, second;
};

struct many {
  long values[6];
};

int calls;
double quotient;
struct pair pair = {7, 8};
struct many many = {{1, 2, 3, 4, 5, 6}};

double divide(double a, double b) {
  calls++;
  quotient = a / b;
  return quotient;
}

long add_pair(struct pair pair) {
  calls++;
  return pair.first + pair.second;
}

// Larger than two registers, so the caller makes a copy in memory.
long add_ends(struct many many) {
  calls++;
  many.values[0] += many.values[5];
  return many.values[0];
}

struct many doubled(struct many many) {
  calls++;
  for (int i = 0; i < 6; i++) many.values[i] *= 2;
  return many;
}

// The last two do not fit into registers.
long add_last(long a, long b, long c, long d, long e, long f, long g, long h, long i, long j) {
  calls++;
  return i + j;
}

int main(void) {
  // Floating point is off until somebody turns it on.
  __asm__ volatile("csrs mstatus, %0" : : "r"(0x2000));
  double half = divide(1, 2);
  long sum = add_pair(pair) + add_ends(many) + add_last(1, 2, 3, 4, 5, 6, 7, 8, 9, 10);
  many = doubled(many);
  return half == 0.5 && sum == 41 && many.values[5] == 12 ? 0 : 1;
}
