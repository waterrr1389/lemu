# Changelog

The format follows [Keep a Changelog](https://keepachangelog.com), and versions
follow [Semantic Versioning](https://semver.org). Before 1.0, a minor version
may change the interface.

## Unreleased

## 0.3.0 *Loop 1* - 2027-01-01

### Added

A machine for AArch64, `lemu::aarch64`:

- The integer instructions of Armv8.0 with FEAT_CRC32 and FEAT_LSE, at EL0 and EL1,
  with exceptions, system registers, the Generic Timer, interrupts, and addresses that
  are translated by tables of 4 KiB pages. `Computer` and everything written against
  it, such as history, work with it.
- All of FEAT_FP and FEAT_AdvSIMD of Armv8.0, as `ID_AA64PFR0_EL1` tells: floating
  point in single and double precision, for scalars and on vectors, conversions from and
  to half precision, and integers on vectors. It obeys FPCR, sets the flags of FPSR, and
  is trapped where `CPACR_EL1` says so. Each of the registers V0 to V31 is two halves of
  64 bits, such as `v0.lo` and `v0.hi`. There is no arithmetic in half precision, and
  there are no cryptographic instructions.
- Up to eight cores, which take turns as harts of RISC-V do.
- The board `virt`, with the addresses and interrupts of the `virt` machine of QEMU: a
  GICv2 interrupt controller, a PL011 serial line, places for virtio disks, a
  devicetree, PSCI over `HVC`, by which a program starts the other cores, and
  semihosting, by which it can print and end with an exit code.
  `aarch64::Pl011::unread` gives the characters that a program has not read from its
  serial line.
- The board `virt-gicv3`, or `aarch64::Config::virt_gicv3`, which is the same with a
  GICv3, `aarch64::Gic3`: its distributor and redistributors are in memory, and its CPU
  interface is in the system registers `ICC_*`.
- `Program::load` takes ELF files for AArch64 and the `Image` of a Linux kernel, which
  it knows by its header and places as the boot protocol says. Kernels that are
  big-endian or have pages of another size than 4 KiB are refused.
  `Program::is_kernel` tells whether a file is such an image.
- `initrd` and `arguments` of `Source` and `aarch64::Config` give a program a RAM disk
  and a command line, which its devicetree tells of. A machine for RISC-V refuses them.
- Linux and Alpine Linux run on both boards, Alpine with programs from its own packages.

For machines of every kind:

- `Program::instruction_set` tells which instruction set a program is for, and
  for RISC-V what its file says about the hart.
- The trait `Boot` makes a machine for a program, so that code can be written
  for whichever kind of machine it is used with.
- The trait `Inspect` tells what those need who show and drive any kind of machine: the
  length of an instruction and its assembly in parts, the register that is always
  zero, whether the registers for floating point hold numbers
  (`Inspect::FLOATS_ARE_NUMBERS`) or bits that can be anything, as the halves of a
  vector register do, the level of a hart and why it rests, the clock, the RAM, the
  disk, whether there is a serial line, the inputs that every machine takes, and why
  one was refused.
- `Observer::start_hart` and `Step::started` tell that a step has started another
  hart, of which the registers begin there.
- `Computer::resumed_stack_pointer_of`, for machines whose traps change the
  stack pointer: calls are followed by the one that the return from a trap
  restores.
- `Symbols::add` and `add_program` take files for AArch64. A file for another
  instruction set than the program is refused.
- `lemu::float` has the functions of AArch64 that RISC-V lacks: `compare_quiet` and
  `compare_signaling`; `minimum_or_nan`, `maximum_or_nan`, `min_num` and `max_num`;
  `multiply_extended`; `round_to_integral`; `to_fixed` and `from_fixed`;
  `reciprocal_estimate`, `reciprocal_square_root_estimate` and both
  `_of_integer`; `reciprocal_step`, `reciprocal_square_root_step` and
  `reciprocal_exponent`.

Its users:

- `lemu run`, `debug`, `serve` and `gdb` take programs for AArch64, kernel images and
  executions of them that were saved. `--machine` names a board of the instruction set of
  the program. `--initrd` gives a kernel its RAM disk and `--append` its command line, as
  `initrd` and `append` do for `load` of `lemu serve`. `--harts`, `--turns` and `--seed`
  are for both instruction sets. A hart that is off or waits for an event is shown as
  such, also as a thread of GDB. `lemu serve` keeps machines of both kinds at the same
  time, and `load` says of which kind one is in `isa`.
- GDB has the vector registers as `$v0` to `$v31`, with `$q0` and the like, `$fpsr` and
  `$fpcr`. In `lemu debug` and `lemu serve` they are halves, such as `v0.lo`, which take
  bits: a number such as 1.5 is for the registers of RISC-V.
- The Python bindings take programs for AArch64, kernel images and saved executions of
  them. `lemu.Machine` makes the kind of machine that its program is for, for AArch64 on
  the board `virt`, or on `virt-gicv3` if `board` says so, and
  `Machine.instruction_set` tells which: `riscv` or `aarch64`. `initrd` and `append` give
  a kernel a RAM disk and a command line. Of a machine for AArch64 the registers are `x0`
  to `x30`, `sp` and the halves of the vector registers, `v0.lo` to `v31.hi`, as numbers
  of 64 bits, `controls` are its system registers by name, `Hart.privilege` is the
  exception level, and `send_interrupt` takes the number of a shared peripheral interrupt
  and no hart.
- The web page opens ELF files and kernel images for AArch64 on the board `virt`, alone
  or with a disk, and saved executions of them. What it does with a program for RISC-V it
  does with them: it goes back, follows a value to where it came from, begins another
  future, finds the cause of a failure, shows the calls, and names the programs on a disk
  of xv6. The line beside the program names the instruction set with the board. A kernel
  opens together with its RAM disk and files with names as well, and starts again with a
  command line that is typed. Halves of vector registers are shown, and changed, as bits
  in hexadecimal.
- Studio opens programs for AArch64, kernel images and saved runs of them, also with a
  disk, `--harts`, `--symbols` and `--user-symbols`. The machine menu lists the boards of
  the instruction set of the program, the status line tells the exception level, and an
  interrupt is asked for by its number among the shared peripheral interrupts. A kernel
  opens with `--initrd` and `--append`, or together with its RAM disk and a disk, and
  keeps them on another machine and among what was opened before. Half a vector register
  is named by its bits, as "bits 127 to 64 of V0", and shown and changed as bits.

### Changed

- Saved executions record their instruction set, `riscv` or `aarch64`, and the RAM disk
  and the command line of the machine, in format 6. Files of earlier formats still
  open; earlier versions of LeMU refuse the new ones as newer.
- The web page names the calls that led to a position by their functions,
  without the offset at which a trap entered one, as `stack` of `lemu debug`
  does.
- Breaking: `Machine`, `Config` and `Input` are no longer re-exported at the top
  of the library. They are in `lemu::riscv`, where another instruction set will
  not be mistaken for them. `OnHart` has no default machine type: write
  `OnHart<Machine>`.
- Breaking: what machines of both kinds have is at the top of the library.
  `riscv::Turns` is `lemu::Turns`, `riscv::Asm` is `lemu::Asm`, `riscv::device::Disk` is
  `lemu::Disk`, and `riscv::device::STEPS_PER_TICK` is `lemu::STEPS_PER_TICK`.
- Breaking: `screen` is a method of the new trait `Inspect` instead of
  `Computer`, which keeps only what the library itself calls. Bring
  `lemu::Inspect` into scope to call it.
- Breaking: `Source` has the new fields `initrd` and `arguments`. `None` for both is
  what it was before.
- Breaking: `Source::machine` makes the kind of machine that its caller asks
  for. Where the type does not follow from its use, write
  `source.machine::<Machine>()`.
- Breaking: `Saved::new`, `open` and `opening` work for any kind of machine, which
  `Opening` has as a parameter. The inputs in `Saved::events` and
  `Saved::scheduled` are of the type `SavedInput`, which is the same for all.
- Breaking: `riscv::float` is `lemu::float`, since its arithmetic is that of IEEE
  754 and not of one instruction set.
  - What IEEE 754 leaves open is decided by `Rules`, which every operation that depends
    on them takes as its first argument: which NaN is the result, whether tininess is
    found before or after rounding, what a NaN is as an integer, whether subnormal numbers
    are flushed to zero, and which half precision is meant. `riscv::FLOAT_RULES` are those
    of RISC-V.
  - `Format::Half`, which is for conversions, `Rounding::Odd`, which rounds to odd, and
    `Flags::FLUSHED`, which says that an operand was flushed, are new.
  - `to_integer` gives zeros above an integer of 32 bits, where it extended the sign.
  - `text`, `classify`, `Format::boxed`, `Format::unboxed` and `Rounding::numbered`, which
    only RISC-V needs, are no longer public. `Inspect::float_text` gives the text of a
    register.
- Breaking: `BOARDS` of the Python bindings has the boards by instruction set,
  as a `dict[str, dict[str, str]]`, since both sets have a board `virt`. Its keys
  are the values of `Machine.instruction_set`, and `lemu.BOARDS["riscv"]` is what
  `lemu.BOARDS` was.

## 0.2.1 - 2026-12-30

### Added

- `lemu serve` is listed in the MCP Registry as `io.github.waterrr1389/lemu`.

## 0.2.0 *Infinity* - 2026-12-30

The first version to be published.

### Added

The machine:

- A deterministic RISC-V computer as a value: RV32 and RV64 IMAFDC, machine,
  supervisor and user mode, Sv32 and Sv39, physical memory protection, traps,
  interrupts, and a clock that follows the step count. Floating point has the
  results and flags of IEEE 754 on every host.
- Up to eight harts, which take turns in an order that is part of the state, so
  that every interleaving can be repeated.
- Cheap snapshots and forks, and observers of everything that an instruction or
  a device does.
- Ready machines: `nemu` and `npc` for programs built for AM, and `virt` for
  operating systems, with the addresses of QEMU's. It boots xv6, Linux and the
  distribution Alpine. The disk belongs to the machine, so every fork and every
  past state has its own.
- Loading of ELF files and flat images, disassembly, and names from further
  files. Names of user programs count only in their own processes.

The past:

- `Execution` and `Recording`: a machine that keeps its past in sparse
  snapshots, can be restored and forked at any position, and is searched
  backwards for the last write, access or breakpoint, on the disk too.
- `Trace`: the origin of a value and the call structure in a window of a
  recording. `compare` tells where two recordings part and what differs.
- `Saved`: an execution as bytes, with its whole past.
- `Recording::search`, `Repeat` and `Saved::opening` do long work in parts, for
  callers with a single thread.

Its users:

- `lemu run`, and `lemu debug`, which goes backwards too.
- `lemu gdb`, a server for GDB with its reverse commands, and `monitor` for those
  of `lemu debug`. Guides for xv6 and for VS Code are in `docs`.
- `lemu nemu`, which takes NEMU's place in an AM workbench (`workbench/`).
- `lemu serve`, for programs and agents: lines of JSON, or the Model Context
  Protocol.
- A reference for differential testing that takes a design's device reads and
  interrupts as inputs instead of skipping them, and checks floating point
  (`crates/lemu-difftest`). It can also stand in for NEMU or Spike.
- A web page that runs programs and operating systems, goes back in their past,
  finds what wrote a register, a word, a pixel or a place on the disk, and shares
  an instant as a link (`web/`).
- Python bindings that run hundreds of forks in parallel, also of machines with several
  harts (`bindings/python`).
- Studio operates live machines and branches off from any point of their past.

### Removed

- The library that recorded RV32 programs of at most two million steps from
  their start to their end.
