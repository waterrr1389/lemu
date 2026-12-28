/* Loads the library the way simulators do, and uses both interfaces. */
#include <assert.h>
#include <dlfcn.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#include "lemu.h"

typedef struct {
  uint32_t gpr[32], pc, priv, mstatus, mtvec, mepc, mcause;
} state_t;

static void *library;

static void *symbol(const char *name) {
  void *found = dlsym(library, name);
  if (!found) {
    fprintf(stderr, "missing symbol %s\n", name);
    _Exit(1);
  }
  return found;
}

#define LOAD(name) __typeof__(&name) p_##name = (__typeof__(&name))symbol(#name)

static const uint32_t program[] = {
    0x100007b7, /* lui a5, 0x10000 */
    0x0047a503, /* lw a0, 4(a5) */
    0x00a780a3, /* sb a0, 1(a5) */
};

static void nemu_interface(void) {
  uint32_t (*version)(void) = (uint32_t (*)(void))symbol("difftest_get_abi_version");
  uint32_t (*size)(void) = (uint32_t (*)(void))symbol("difftest_get_state_size");
  void (*copy)(uint32_t, void *, size_t, bool) =
      (void (*)(uint32_t, void *, size_t, bool))symbol("difftest_memcpy");
  void (*regcpy)(state_t *, uint32_t) = (void (*)(state_t *, uint32_t))symbol("difftest_regcpy");
  void (*exec)(uint64_t) = (void (*)(uint64_t))symbol("difftest_exec");
  void (*raise_intr)(uint64_t) = (void (*)(uint64_t))symbol("difftest_raise_intr");
  void (*init)(int) = (void (*)(int))symbol("difftest_init");

  assert(version() == 1 && size() == sizeof(state_t) && sizeof(state_t) == 152);
  init(1234);
  copy(0x80000000, (void *)program, sizeof program, true);
  uint32_t back[3] = {0};
  copy(0x80000000, back, sizeof back, false);
  assert(memcmp(back, program, sizeof back) == 0);

  state_t state = {.pc = 0x80000000, .priv = 3, .mstatus = 0x1808, .mtvec = 0x80000100};
  state.gpr[5] = 0x12345678;
  regcpy(&state, 1);
  exec(1);
  regcpy(&state, 0);
  assert(state.gpr[15] == 0x10000000 && state.gpr[5] == 0x12345678);
  assert(state.pc == 0x80000004 && state.mstatus == 0x1808);
  /* mie is 0, so this must not be taken. */
  raise_intr(0x80000007);
  regcpy(&state, 0);
  assert(state.pc == 0x80000004 && state.mcause == 0);
  /* EBREAK, then MRET, which leaves mstatus alone: the caller asked for it. */
  static const uint32_t end[] = {0x00100073, 0x30200073};
  copy(0x80000004, (void *)end, sizeof end, true);
  state.mepc = 0x80000040;
  regcpy(&state, 1);
  exec(1);
  regcpy(&state, 0);
  assert(state.pc == 0x80000008);
  exec(1);
  regcpy(&state, 0);
  assert(state.pc == 0x80000040 && state.mstatus == 0x1808);
}

static void own_interface(void) {
  LOAD(lemu_abi_version);
  LOAD(lemu_new);
  LOAD(lemu_free);
  LOAD(lemu_fork);
  LOAD(lemu_write);
  LOAD(lemu_check);
  LOAD(lemu_check_registers);
  LOAD(lemu_register);
  LOAD(lemu_message);
  assert(p_lemu_abi_version() == LEMU_ABI_VERSION);

  char error[100] = "";
  lemu_range ram = {0x80000000, 1 << 20}, device = {0x10000000, 8};
  lemu_config config = {.xlen = 16, .ram = &ram, .ram_count = 1,
                       .devices = &device, .device_count = 1};
  assert(!p_lemu_new(&config, error, sizeof error) && strstr(error, "xlen"));
  config.xlen = 32;
  lemu_ref *ref = p_lemu_new(&config, NULL, 0);
  assert(ref && p_lemu_write(ref, 0x80000000, program, sizeof program));
  assert(!p_lemu_write(ref, 0x10000000, program, 1));
  assert(strstr(p_lemu_message(ref), "0x10000000"));

  lemu_commit design = {.has = LEMU_PC | LEMU_REGISTER, .pc = 0x80000000,
                       .rd = 15, .rd_value = 0x10000000}, expected;
  assert(p_lemu_check(ref, &design, NULL) == 0);
  lemu_ref *other = p_lemu_fork(ref);

  design = (lemu_commit){.has = LEMU_REGISTER | LEMU_ACCESS, .rd = 10, .rd_value = 0xa1b2c3d4,
                        .access_count = 1};
  design.access[0] = lemu_bus_read(0x10000004, 4, 0xa1b2c3d400000000, 8);
  assert(p_lemu_check(ref, &design, &expected) == 0);
  assert(expected.pc == 0x80000004 && expected.access[0].addr == 0x10000004);

  design = (lemu_commit){.has = LEMU_ACCESS, .access_count = 1};
  design.access[0] = lemu_bus_write(0x10000000, 0xd400, 0x2, 4);
  lemu_ref *third = p_lemu_fork(ref);
  assert(p_lemu_check(ref, &design, &expected) == 0);
  design.access[0] = lemu_bus_write(0x10000000, 0xd400, 0x4, 4);
  assert(p_lemu_check(third, &design, &expected) == LEMU_ACCESS);
  assert(expected.access[0].addr == 0x10000001 && expected.access[0].value == 0xd4);
  printf("%s\n", p_lemu_message(third));

  /* The fork is still where it was made, and gets another answer. */
  design = (lemu_commit){.has = LEMU_REGISTER, .rd = 10, .rd_value = 5};
  assert(p_lemu_check(other, &design, NULL) == 0);
  assert(p_lemu_register(other, 10) == 5 && p_lemu_register(ref, 10) == 0xa1b2c3d4);
  uint64_t registers[16] = {[10] = 6, [15] = 0x10000000};
  assert(!p_lemu_check_registers(other, registers, 16));
  assert(strstr(p_lemu_message(other), "a0"));
  p_lemu_free(ref);
  p_lemu_free(other);
  p_lemu_free(third);
}

/* fmv.w.x fa0, a0 on a design that has F without D, and on a copy of it. */
static void floating_point(void) {
  LOAD(lemu_new);
  LOAD(lemu_free);
  LOAD(lemu_fork);
  LOAD(lemu_write);
  LOAD(lemu_set_csr);
  LOAD(lemu_set_register);
  LOAD(lemu_register);
  LOAD(lemu_check);
  static const uint32_t move = 0xf0050553;
  lemu_range ram = {0x80000000, 1 << 20};
  lemu_config config = {.xlen = 32, .flen = 16, .ram = &ram, .ram_count = 1};
  char error[100] = "";
  assert(!p_lemu_new(&config, error, sizeof error) && strstr(error, "flen"));
  config.flen = 32;
  lemu_ref *ref = p_lemu_new(&config, NULL, 0);
  assert(ref && p_lemu_write(ref, 0x80000000, &move, sizeof move));
  assert(p_lemu_set_csr(ref, 0x300, 0x3800) && p_lemu_set_register(ref, 10, 0x3fc00000));
  assert(p_lemu_set_register(ref, 63, 1) && !p_lemu_set_register(ref, 64, 1));
  lemu_ref *copy = p_lemu_fork(ref);
  lemu_commit design = {.has = LEMU_REGISTER | LEMU_FFLAGS, .rd = 32 + 10, .rd_value = 0x3fc00000};
  lemu_commit expected;
  assert(p_lemu_check(ref, &design, &expected) == 0);
  assert(p_lemu_check(copy, &design, NULL) == 0);
  assert(expected.has & LEMU_FFLAGS && expected.rd == 42);
  assert(p_lemu_register(ref, 42) == 0xffffffff3fc00000);
  p_lemu_free(ref);
  p_lemu_free(copy);
}

int main(int argc, char **argv) {
  assert(argc == 2);
  library = dlopen(argv[1], RTLD_NOW | RTLD_LOCAL);
  if (!library) {
    fprintf(stderr, "%s\n", dlerror());
    return 1;
  }
  nemu_interface();
  own_interface();
  floating_point();
  puts("ok");
  return 0;
}
