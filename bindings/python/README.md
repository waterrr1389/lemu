# LeMU for Python

Whole computers as Python values: run them, copy them hundreds of times, change
them, compare them, and ask what happened in their past.

```sh
pip install ./bindings/python      # needs a Rust toolchain; Python 3.10 or newer
```

```python
import lemu

machine = lemu.Machine("web/programs/system-nemu.elf")
machine.run(1_000_000)
machine.send_serial("rename 1 primefinder\r")
stop = machine.run()                              # <Stop ended: ... exit code 1 ...>
print(machine.output.decode())                    # ... kernel panic: exception 5 ...

pointer = machine.address("tasks+0x101c")         # the pointer that was broken
write = machine.last_write((pointer, 4))
print(machine.step_at(write.position))            # the instruction that broke it

other = machine.fork(at=write.position - 100)     # the same past, another future
other.registers["a0"] = 0
print(machine.compare(other))
```

- The program decides the kind of machine: an ELF file for RISC-V or AArch64, the
  `Image` of a Linux kernel for AArch64, or a flat image for RISC-V.
  `machine.instruction_set` is `"riscv"` or `"aarch64"`, and
  `lemu.BOARDS[machine.instruction_set]` are the boards it could have. A machine
  for AArch64 is on `virt` unless `board` names `virt-gicv3`, which has a GICv3
  instead of a GICv2. It has the registers `x0` to `x30` and `sp`, the vector
  registers V0 to V31 as halves of 64 bits, `v0.lo` and `v0.hi` to `v31.lo` and
  `v31.hi`, and its system registers as `controls`, such as `controls["esr_el1"]`
  or `controls["fpcr"]`; it has no keyboard and no screen.
  `send_interrupt(1)` makes a shared peripheral interrupt pending, here that of
  the serial line, for whichever hart the interrupt controller chooses.
- `Machine("Image", initrd="initrd.cpio", append="console=ttyAMA0")` starts a kernel
  with a RAM disk, given as a path or as bytes, and a command line. Both are for
  AArch64 only.
- A `Machine` always remembers its past. `fork(at=position)` goes back;
  what arrived later arrives there again, unless `forget_schedule()` is called.
- Its past is kept as snapshots, which may take 1 GiB for each machine that runs
  for long. `set_snapshot_memory(bytes)` allows less, for this machine and for the
  forks made from it afterwards; `snapshot_bytes` tells how much they take.
- `run()` stops at breakpoints (`code=`) and at accesses to memory (`reads=`,
  `writes=`). It does not hold the interpreter lock, so threads run machines in
  parallel, and Ctrl-C works.
- `save()` gives bytes that `Machine.open()` opens, and so do the other parts of
  LeMU. The web page opens only machines with one hart.
- `Machine(..., harts=2, seed=1)` has several harts. `machine.harts[1].registers`
  are those of one of them, and `Step.hart` tells which one made a step. Forks with
  `set_turns(seed=...)` try other orders, and `give_turn(1, 50)` decides about one.
  The harts of an AArch64 machine other than the first are off until the program
  starts them.

All of it is described in
[`__init__.pyi`](python/lemu/__init__.pyi). `examples/fuzz.py` forks 400
machines from one instant and finds out why some of them panic.

To work on the bindings: `maturin develop` in a virtual environment, then
`pytest`.
