# Differential testing with RVBranch

Runs a reference beside a RISC-V design, in simulation or another emulator, and
reports the first instruction on which they disagree.

```sh
cargo build --release -p rvbranch-difftest    # target/release/librvbranch_difftest.so
```

The library has two interfaces.

## In place of NEMU or Spike

A harness that loads `riscv32-nemu-interpreter.so` or `riscv32-spike-so` can
load this library instead. It has the functions of version 1 of
`difftest/arch/riscv32.h`: `difftest_init`, `difftest_memcpy`,
`difftest_regcpy`, `difftest_exec`, `difftest_raise_intr`,
`difftest_get_abi_version` and `difftest_get_state_size`. For NPC:

```sh
meson setup build-npc-diff npc -Ddifftest=true \
    -Dnemu_so=/path/to/rvbranch/target/release/librvbranch_difftest.so
```

The reference follows the specification, by which traps and `mret` change
`mstatus`. A design that leaves it alone is compared under the same convention
with `RVBRANCH_DIFFTEST=keep-mstatus` in the environment.

## Without skipping

In that interface the reference cannot learn what a device answered. Harnesses
therefore skip instructions that use a device, and copy the state of the design
into the reference. A wrong address, a wrong byte sent to the serial line or a
value in the wrong register is copied along with it.

[`include/rvbranch.h`](include/rvbranch.h) has a second interface. The design
reports what each instruction did: the accesses it made, the register it wrote,
the trap it took, whatever is known. The reference takes only what comes from
outside from that report, namely values read from devices, interrupts and
counters. It then executes the instruction itself and compares the rest:

```text
step 676, pc 0x8000120c: lw a4, 0(a4)
  access    design    load 0x02000004, 4 bytes, 0x0
            reference load 0x02000000, 4 bytes, 0x0
```

A design with floating point sets `flen` in the configuration to 64, or to 32 if
it has F without D. `f0` to `f31` are the registers 32 to 63, and `RVB_FFLAGS`
compares the flags after each instruction:

```text
step 7, pc 0x80000018: fdiv.s fa2, fa1, fa0
  fflags    design    none
            reference 0x01 (NX)
```

The interface of NEMU has no place for these registers. There the reference has
no floating point, so that its instructions are illegal.

There can be any number of references in a process, and `rvb_fork` copies one,
for instance to see what another answer would have led to.

A design with an AXI bus can report its accesses with a passive observer:

```systemverilog
module LsuObserver(input logic clk, reset, input axi_req_t req, input axi_rsp_t rsp);
  import "DPI-C" function void report_read(input int addr, input int size, input int data);
  import "DPI-C" function void report_write(input int addr, input int data, input int strobe);
  logic [31:0] raddr, waddr, wdata;
  logic [2:0] rsize;
  logic [3:0] strobe;
  always @(posedge clk) if (!reset) begin
    if (req.ar_valid && rsp.ar_ready) begin raddr <= req.ar.addr; rsize <= req.ar.size; end
    if (req.aw_valid && rsp.aw_ready) waddr <= req.aw.addr;
    if (req.w_valid && rsp.w_ready) begin wdata <= req.w.data; strobe <= req.w.strb; end
    if (rsp.r_valid && req.r_ready) report_read(raddr, 1 << rsize, rsp.r.data);
    if (rsp.b_valid && req.b_ready) report_write(waddr, wdata, {28'b0, strobe});
  end
endmodule
```

The harness turns them into accesses and checks each commit:

```c
static rvb_commit commit;

void report_read(int addr, int size, int data) {
  commit.access[commit.access_count++] = rvb_bus_read((uint32_t)addr, size, (uint32_t)data, 4);
}
void report_write(int addr, int data, int strobe) {
  commit.access[commit.access_count++] = rvb_bus_write((uint32_t)addr, (uint32_t)data, strobe, 4);
}

void on_commit(uint32_t pc, uint32_t next, uint32_t rd, uint32_t value,
               const uint64_t registers[16]) {
  commit.has = RVB_PC | RVB_REGISTER | RVB_ACCESS | RVB_NEXT;
  commit.pc = pc;
  commit.next = next;
  commit.rd = rd; /* 0 if the instruction writes none */
  commit.rd_value = value;
  if (rvb_check(ref, &commit, NULL) != 0 || !rvb_check_registers(ref, registers, 16))
    fprintf(stderr, "%s\n", rvb_message(ref));
  commit = (rvb_commit){0};
}
```

This assumes that a design completes one instruction at a time. One with more
in flight has to report the accesses of an instruction with its commit.

Rust harnesses use the same thing as a library, `rvbranch_difftest::Reference`.
