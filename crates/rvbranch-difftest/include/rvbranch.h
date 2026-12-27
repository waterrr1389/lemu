/* A reference for differential testing that checks every instruction of a
 * RISC-V design, also those that talk to devices or take interrupts.
 *
 * Other references skip such instructions, because they cannot know what a
 * device answered. This one is told: the design reports what each completed
 * instruction did, the reference takes values from devices and interrupts out
 * of that report, executes the instruction itself, and compares the rest.
 *
 *   rvb_range ram = {0x80000000, 32 << 20}, uart = {0x10000000, 8};
 *   rvb_config config = {.xlen = 32, .ram = &ram, .ram_count = 1,
 *                        .devices = &uart, .device_count = 1};
 *   char error[200];
 *   rvb_ref *ref = rvb_new(&config, error, sizeof error);
 *   rvb_write(ref, 0x80000000, image, image_size);
 *   rvb_set_pc(ref, 0x80000000);
 *
 *   // for every instruction that the design completes
 *   if (rvb_check(ref, &commit, NULL) != 0) fputs(rvb_message(ref), stderr);
 *
 * Any number of references can exist in a process. Each may be used by one
 * thread at a time.
 */
#ifndef RVBRANCH_H
#define RVBRANCH_H

#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

/* rvb_abi_version() returns this if the library matches the header. */
#define RVB_ABI_VERSION 2u

typedef struct rvb_ref rvb_ref;

typedef struct {
  uint64_t base, size;
} rvb_range;

typedef struct {
  uint32_t xlen;    /* 32 or 64 */
  bool compressed;  /* whether the design has compressed instructions */
  /* Whether a misaligned load or store in RAM raises an exception. If not, it
   * has to succeed. */
  bool misaligned_traps;
  /* Width of the floating point registers: 0 if there are none, 64 with F and
   * D, 32 with F alone. The reference always has D too, so with 32 a program
   * must not use double precision, not even to see it fail. */
  uint8_t flen;
  const rvb_range *ram;
  size_t ram_count;
  /* Loads from here take their value from the design. */
  const rvb_range *devices;
  size_t device_count;
} rvb_config;

/* Which fields of a commit the design reports. Only these are compared, so a
 * design can start with what it has. The bits also tell what differs. */
#define RVB_PC       (1u << 0)
#define RVB_INST     (1u << 1)
#define RVB_REGISTER (1u << 2) /* rd and rd_value */
#define RVB_ACCESS   (1u << 3) /* access_count and access */
#define RVB_TRAP     (1u << 4) /* trap and cause */
#define RVB_TVAL     (1u << 5)
#define RVB_NEXT     (1u << 6)
#define RVB_FFLAGS   (1u << 7)
/* Only in results: the reference could not make the step. */
#define RVB_FAILED   (1u << 31)

enum { RVB_LOAD = 0, RVB_STORE = 1 };
enum { RVB_NO_TRAP = 0, RVB_EXCEPTION = 1, RVB_INTERRUPT = 2 };

typedef struct {
  uint64_t addr;
  uint64_t value; /* the bytes transferred, starting at the lowest bit */
  uint8_t size;   /* 1, 2, 4 or 8; FLD and FSD are one access of 8 everywhere */
  uint8_t kind;   /* RVB_LOAD or RVB_STORE */
} rvb_access;

#define RVB_ACCESSES 4

/* What one step did: an instruction, or an interrupt taken before one. */
typedef struct {
  uint32_t has; /* RVB_PC | ... */
  uint32_t inst;
  uint64_t pc;
  uint64_t next; /* address of the next instruction */
  uint64_t rd_value;
  uint64_t cause; /* without the bit that marks interrupts in mcause */
  uint64_t tval;
  uint8_t rd;     /* 0 if no register was written; 32 to 63 are f0 to f31 */
  uint8_t trap;   /* RVB_NO_TRAP, RVB_EXCEPTION or RVB_INTERRUPT */
  uint8_t access_count;
  uint8_t fflags; /* the whole register after the instruction */
  rvb_access access[RVB_ACCESSES]; /* in order; an atomic loads, then stores */
} rvb_commit;

uint32_t rvb_abi_version(void);

/* A machine at reset, with zeroed memory. NULL if the configuration cannot be;
 * the reason is written to `error`, which may be NULL. */
rvb_ref *rvb_new(const rvb_config *config, char *error, size_t error_size);
void rvb_free(rvb_ref *ref);
/* An independent copy, for instance to try what a different answer would do.
 * Costs little: memory is shared until one of them writes to it. */
rvb_ref *rvb_fork(rvb_ref *ref);

/* False, without any change, if not all of it is RAM. */
bool rvb_write(rvb_ref *ref, uint64_t addr, const void *data, size_t size);
bool rvb_read(rvb_ref *ref, uint64_t addr, void *data, size_t size);

uint64_t rvb_pc(const rvb_ref *ref);
void rvb_set_pc(rvb_ref *ref, uint64_t pc);
/* Registers 32 to 63 are f0 to f31. They have 64 bits here whatever flen says;
 * a single has ones in the upper half. */
uint64_t rvb_register(const rvb_ref *ref, uint32_t index);
bool rvb_set_register(rvb_ref *ref, uint32_t index, uint64_t value);
bool rvb_csr(rvb_ref *ref, uint32_t number, uint64_t *value);
bool rvb_set_csr(rvb_ref *ref, uint32_t number, uint64_t value);
uint32_t rvb_privilege(const rvb_ref *ref);
bool rvb_set_privilege(rvb_ref *ref, uint32_t level);

/* Makes the step the design has made and compares. Returns 0 if they agree, or
 * the bits of the fields that differ; rvb_message then has the instruction and
 * both sides. `expected`, unless NULL, gets the step as it should have been.
 *
 * After a difference the reference has made the correct step, so checking can
 * go on. With RVB_FAILED it has not moved: the design took an interrupt that is
 * not enabled, trapped where there is no handler, or did not say what it got
 * from a device.
 *
 * Reads of cycle, time and instret, of mip, and of the registers that identify
 * a design (misa, mvendorid, ...) get their value from rd_value, so a commit
 * without RVB_REGISTER differs in it there. A store-conditional may fail in a
 * design at any time: rd_value tells, or if it is not reported or rd is 0, that
 * RVB_ACCESS shows no store.
 *
 * A design may call floating point changed (FS in mstatus and sstatus) although
 * nothing has changed it, or know no other state but off.
 *
 * A load or store access fault at a device means that the device answered with
 * a bus error, which is an input like any other answer. An access that ends
 * with an exception does not count for access_count.
 *
 * EBREAK is a breakpoint exception; a harness that ends there does not report
 * it. */
uint32_t rvb_check(rvb_ref *ref, const rvb_commit *design, rvb_commit *expected);
/* Compares the first `count` registers, for a design that shows them. False
 * too if the reference has fewer: 32, or 64 with floating point. */
bool rvb_check_registers(rvb_ref *ref, const uint64_t *registers, size_t count);

/* Why the last call failed or what differed. Valid until the next call with
 * this reference. */
const char *rvb_message(const rvb_ref *ref);

/* An access as a bus shows it: `data` has each byte on its own lane, and the
 * lowest lane belongs to `addr` rounded down to the width of the bus, which is
 * `lanes` bytes. */
static inline rvb_access rvb_bus_read(uint64_t addr, uint8_t size, uint64_t data,
                                      unsigned lanes) {
  rvb_access access;
  access.addr = addr;
  access.value = data >> (8 * (addr % lanes));
  access.size = size;
  access.kind = RVB_LOAD;
  return access;
}

/* Here `strobe` tells which lanes are written, and thereby address and size. */
static inline rvb_access rvb_bus_write(uint64_t addr, uint64_t data, uint8_t strobe,
                                       unsigned lanes) {
  rvb_access access;
  unsigned first = 0, size = 0;
  while (first < 8 && !(strobe >> first & 1)) first++;
  while (first + size < 8 && (strobe >> (first + size) & 1)) size++;
  access.addr = addr - addr % lanes + first;
  access.value = first < 8 ? data >> (8 * first) : 0;
  access.size = (uint8_t)size;
  access.kind = RVB_STORE;
  return access;
}

#ifdef __cplusplus
}
#endif

#endif
