# Architecture

LeMU is a library that controls, observes, copies and reproduces a computer
completely. A computer is an ordinary value. The command line, Studio, the
DiffTest reference, the bindings and agents are all users of this library, and
none of them has access that the others lack.

## Layers

```text
Studio   command line   DiffTest .so   Python   browser
------------------------------------------------------- public API
history      recordings, traces, reverse execution, comparison
computer     Computer, Inspect, Observer, Snapshot, Stop
machines     riscv, aarch64    each with its devices
memory       copy-on-write RAM
```

Each layer knows only those below it. History is written against `Computer` and
works for every instruction set; a machine knows nothing about history.
`Computer` has only what the library itself calls, in history and in views such
as `OnHart`. What a machine shows to people or takes from them, and the library
never asks for, such as its screen or a key, is in `Inspect`.

A frontend serves machines of every kind, and chooses the kind once: where a
program or a saved execution is opened, by `Program::instruction_set`. What
follows is written for any machine, generic over `Computer` and `Inspect`. An
enum of two machines could not be a `Computer`, whose observers are written for
one kind, so the choice is kept outside: `Any` in the command line, an enum of
two sessions in the module of the web page, one of two executions in the class
of Python, which cannot have a type parameter, and in Studio a window whose root
is replaced by one for the other kind. No frontend asks which kind it has in the
middle of its work, and none has a decoder of its own: the parts of an instruction,
its length and what its values came from are told by the machine.

`Inspect` has what at least two frontends ask of any machine: an instruction in
parts, the register that is always zero, whether the registers for floating point
hold numbers (`FLOATS_ARE_NUMBERS`), the level of a hart and why it rests, the
clock, the RAM, the disk, the inputs that every machine takes. What only one
frontend knows about each kind stays in that frontend, behind a trait of its own
that both machines implement: `Target` in the command line; `Kind` in Python,
for the names of control registers and the input that changes the turns; `Kind`
in the module of the page, for the traps that are calls of a system and for the
place a value was copied from; `Kind` in Studio, for the boards in its menu, the
names of the levels and of the registers for floating point, which are halves of vector
registers for AArch64, and the words of its prompt for an interrupt.

## Rules that everything relies on

**A machine is deterministic.** Its state and the inputs sent to it decide
everything. No code below the public API reads the host's clock, files, random
numbers or environment. Time inside a machine follows from the step count.

Two things of the host are used to be faster, and neither can change an answer:

- *Its arithmetic for floating point.* `float/exact.rs` defines every result
  with integers alone. It names no instruction set: the machine gives the rules for
  what IEEE 754 leaves open, such as which NaN is the result, to every operation.
  The interpreter takes a shortcut through the host only where it can prove result
  and flags, and never for a NaN. The shortcuts take no rules, as they are for those
  of RISC-V only: AArch64 takes none, and computes everything with integers. At its
  first instruction for floating point, each run of a RISC-V machine computes a few
  numbers whose results are known, since a program that embeds the library may
  have changed the rounding of its thread or turned subnormal numbers into zeros. If
  one is wrong, the run uses integers only. So those settings must not change during
  a run, as from an `Observer`, and exceptions for floating point must not be made to
  end the program. Which snapshots a long recording keeps is computed with it as
  well, without this check; that decides only how much has to be executed again.
- *Its processors.* A search backwards looks at several stretches of a recording
  at the same time, as many as there are processors. Their results are taken in the
  order of the stretches, so the last place wins whichever thread is done first.
  Only how often a condition of the caller is asked depends on the host.

**Position is the step count.** A step executes one instruction or takes one
interrupt of one hart. Position *p* is the state after *p* steps, of all harts
together. Inputs and edits happen at a position, before the step that follows it.

**Harts take turns, and the order is state.** `Computer::hart` tells which one
makes the next step. How long its turn lasts and who comes next follow from the
state of the machine, random lengths included, and an `Input` can give the turn to
a hart. One that finds a lock taken gives its turn away, since no other can release
the lock before: it finds the value that it stores there, with `amoswap`, `SWP` or
an exclusive store. So does one that waits for an event. That too follows from the
state, so a run is repeated exactly, whatever the interleaving. How it works is the
same for each instruction set, in `turns.rs`. This is settled at every position: `Machine::settle` runs after each change from outside, and doing it
twice changes nothing.

**Everything from outside is an `Input`.** What a device has received is state
and is copied by a fork. What has not arrived yet belongs to the environment.
An instruction that needs a value from outside does not complete; the machine
stops with `Waiting` and is unchanged until an answer is sent.

**Effects are reported once.** An `Observer` hears what an instruction did from
the code that did it. Nothing else decodes an instruction to find out what it
accessed. Without an observer this costs nothing.

**An instruction is defined once.** Its encoding is a row in the `inst.rs` of
its machine, its meaning an arm in the `semantics.rs` next to it. `execute` is
generic over what a value is: with numbers it is the interpreter, with other
values an analysis. Disassembly, dependencies and descriptions derive from the
same two places.

**History is bought when it is wanted.** Running records nothing. A recording
keeps sparse snapshots and the inputs between them, so its size does not follow
the number of steps. Detailed indexes are made for a window by executing it
again. [history.md](history.md) says what the answers mean.

**The specification decides.** Conventions of other emulators, such as EBREAK
ending a program, are choices in a machine's configuration and never change what
an instruction means by default.

## Where the architecture leaves us free

- The clock runs at 10 MHz, one tick for ten steps. `WFI` moves it on to the
  next timer interrupt instead of spending steps. Without one it completes, and
  the machine stops with `Waiting` until something arrives.
- Memory is sequentially consistent: each step sees every earlier one of every
  hart. RVWMO and the memory model of AArch64 allow this, so programs that are right
  stay right, but one that forgets a `fence` or `DMB` may show no mistake. The same
  holds for `fence.i` and `sfence.vma`, `IC` and `TLBI`: new code and new page tables
  count for all harts at once.
- A hart that sleeps gets no turns. An interrupt from another hart or a timer wakes
  it when turns change, so up to one turn late. One that is gone by then does not
  wake it. The clock moves on only if all harts sleep.
- Misaligned loads and stores succeed in RAM.
- An exception whose handler cannot be fetched stops the machine with `Fault`.
  The architecture would trap forever at that point.
- `EBREAK` as the end of a program, a fault, and a read that waits for an answer
  stop the machine with all its harts.

For AArch64 also:

- An instruction whose behaviour is CONSTRAINED UNPREDICTABLE is UNDEFINED: a load
  of the same register twice, writeback to a register that is loaded or stored, an
  exclusive store whose status register is one of its operands. Bits that should
  be 0 or 1 are ignored instead.
- A vector register is two registers of 64 bits: `v0.lo` has bits 63 to 0 of V0, and
  `v0.hi` bits 127 to 64. An instruction that writes one writes both, the low one
  first.
- An instruction that gives one number in a vector register, a half, a single or a
  double, writes all 128 bits, with zeros above the number. What is above an operand in
  its register has no influence. Only `FMOV` to the upper half of a register keeps the
  lower one, which is reported as a copy of itself.
- An instruction on the lanes of vectors computes each half of its result by itself, from
  the halves that it needs, and both before it writes either. If it uses 64 bits of its
  registers or only their lowest lane, the rest of the result is zero. Only those that put
  one lane into a register (`INS`) or smaller lanes into its upper half keep the other lanes,
  and a half that stays is reported as a copy of itself. The latter are `XTN2` and its kin,
  the shifts that narrow, such as `SHRN2`, the upper halves of sums, such as `ADDHN2`, and
  the conversions `FCVTN2` and `FCVTXN2`.
- `FMAXV`, `FMINV`, `FMAXNMV` and `FMINNMV` combine the lower two lanes, then the upper two,
  and then both results. This decides which NaN is the result if there are several.
- `SLI` and `SRI` shift a lane into `Rd` and keep the bits of `Rd` that the shift leaves free,
  so each half of the result depends on both registers, even if the distance is 0.
- FPSR is reported by an instruction that changes it, so not if the flags that it raises
  were set before. An instruction for floating point that can raise one always depends on
  FPCR and FPSR, also if it is one on lanes: all of these but `FABS`, `FNEG` and `FMOV`. One
  on lanes that can saturate depends on FPSR, whose QC it sets, and not on FPCR. What all
  lanes raise changes FPSR once, which is then one result of both halves together.
- A Q register in memory is reported as two accesses of 8 bytes, the lower address
  first, but aligned as one: where alignment is required, the address is a multiple of
  16, for each register of a pair as well. A load or store of two vector registers that
  faults changes nothing, neither registers nor memory, whichever of the two caused it.
  The architecture lets a store have written the first one.
- A structure, which `LD1` to `LD4` and their kin load or store, is reported as its
  elements, in the order of their addresses, and each is aligned by its own size: where
  alignment is required, the address is a multiple of that, not of the size of a register.
  One that faults changes nothing, neither registers nor memory, whichever element caused
  it. The architecture does not require that: it lets the elements before have been loaded
  or stored.
- All of FEAT_FP and FEAT_AdvSIMD of Armv8.0 is there, and `ID_AA64PFR0_EL1` says so. What
  is optional beside them or came later is UNDEFINED, and the ID registers tell that it is
  absent, so that a program which asks does without: arithmetic in half precision, the
  cryptographic instructions with `PMULL` of 64 bits, `SQRDMLAH`, dot products, complex
  numbers, BFloat16, products of matrices, SVE and SME.
- FPCR keeps AHP, DN, FZ and RMode, and FPSR keeps QC, IDC, IXC, UFC, OFC, DZC and IOC.
  The other bits read as zero: those of optional features and of AArch32, vectors of
  another length, and the enables for traps, since no exception for floating point is
  trapped. Both registers begin with 0, as the vector registers do, where the
  architecture leaves them UNKNOWN.
- `LDXR` and its variants leave a mark, and `STXR` succeeds with the mark of the
  same virtual address, size and place in memory. Exceptions, `ERET`, `CLREX`,
  every `STXR` and a change of memory from outside end it; stores of the same
  processor do not. A store of another processor or of a disk ends it if it is in
  the same 64 bytes, even if it stores what is there. An emulator that compares
  values instead, such as QEMU, differs. `STXR` checks the alignment of the address first, then whether there is
  a mark for it, and only then translates it.
- A physical address has 40 bits. Without translation, a longer one is an address
  size fault, and one without memory a synchronous external abort.
- Data is in Device memory as long as nothing is translated, as the architecture
  says. So misaligned accesses fault whatever `SCTLR_EL1.A` is, and so does every
  `DC ZVA`.
- Translation has stage 1 with a granule of 4 KiB and 25 to 48 bits of addresses in
  each half. Another granule in `TCR_EL1` is taken for this one, and another size
  for the nearest of these. The machine never marks a page as accessed: that is
  an access flag fault.
- Each access behaves as if it read the tables, so a changed entry counts at once,
  whoever changed it. `TLBI`, `IC` and barriers have nothing to do, and an address
  space number has no effect. A processor may use an old entry until `TLBI`, which
  a program without it will not notice here.
- `TCR_EL1.TBI0` and `TBI1` take the top byte out of an address also when nothing
  is translated. `FAR_EL1` keeps that byte, and a branch leaves it out of the
  program counter.
- An access that is not aligned is one of each page that it has bytes in. The first
  page that forbids it gives the fault, and then nothing is written. If only the
  second one is Device memory, it is an alignment fault, too.
- `DC` and `IC` by address translate it, and cause the faults of a store. For EL0
  the page has to be readable, for `DC IVAC` writable; EL1 needs no right for the
  others. `AT` leaves a fault in `PAR_EL1`, but is itself aborted if a table is
  not in memory.
- Instructions are executed from Device memory as from any other. A kind of memory
  that `MAIR_EL1` reserves is Device memory if its upper four bits are 0, and
  Normal if not.
- A processor that has lost its mark to another one keeps its turn for at least 65
  steps from the `STXR` that failed. So its next attempt succeeds, and no processor
  fails for ever, however short the turns are.
- `WFE` uses the event register up, or if that is empty gives the turn away until
  there is an event: `SEV` of any processor, the end of the mark by somebody else,
  the event stream of `CNTKCTL_EL1`, or an interrupt that is not masked. `SEVL` and
  `ERET` set only the register of their own processor. `WFE` may complete at any time,
  so if no other processor can go on, one that waits for an event does: a program
  that misses an event does not stop, and with one processor `WFE` never waits. At EL0
  it is trapped where `SCTLR_EL1.nTWE` forbids waiting and the register is empty.
  `YIELD` does nothing.
- An interrupt is taken before the first instruction for which it is signalled and
  not masked, so a write that unmasks it or makes a timer due counts at once,
  without an `ISB`.
- `CNTPCT_EL0` and `CNTVCT_EL0` are both the clock of the machine. `CNTFRQ_EL0`
  begins with its frequency and can be written, which changes nothing else. Each
  processor has timers of its own, and all have the same clock. A timer whose `CVAL` is the largest
  number is not set: a program that sleeps with no other timer waits for something
  from outside.
- An interrupt whose handler cannot be fetched stops the machine with `Fault`, as an
  exception does.
- `SMC` is UNDEFINED, and so are `HVC` and `HLT` where a machine has neither
  firmware nor debugger. System registers that the machine does not have are
  UNDEFINED, too, except the free places between the identification registers,
  which are 0. Reserved bits cannot be written.
- There are two breakpoints and two watchpoints, the least number that a processor can
  have. Their registers keep what is written, since a kernel clears them when it starts,
  but they have no effect: `MDSCR_EL1` cannot enable them.
- Exclusive and atomic instructions and `DC ZVA` work on RAM only. On a device they
  are an external abort, or for `STXR` without a mark a failure. An access that is
  not aligned is an external abort there, too, if the tables call a device Normal
  memory.
- A pair that is loaded from devices outside takes both of its answers in one step.
  It waits, unchanged, until both are there or one of them is an error. A structure does
  the same with one answer for each element.

What its GICv2 does where the specification leaves a choice:

- There are 96 interrupts, of which 64 are shared, and 32 levels of priority: the
  lower three bits are 0. The least binary point is 2, for group 1 it is 3.
- SGIs are always enabled. The interrupts of the timers are level-sensitive, and
  this cannot be changed. An SPI can be either.
- With one processor, `GICD_ITARGETSR` is 0 and ignores writes. With several, the
  bits of those that do not exist do.
- An SPI for several processors is signalled to each of them, and the first that
  acknowledges it has it. While it is active, none is told of the next one.
- If `GICD_CTLR` disables the group of the most important pending interrupt, nothing
  is signalled, even if one of the other group is pending as well. `GICC_HPPIR`
  tells of an interrupt whose group `GICC_CTLR` disables.
- Of what is UNPREDICTABLE, a write to `GICC_EOIR` of an interrupt that is not
  active has no effect, nor has one to `GICC_DIR` without `EOImode`.
- An interrupt can be sent from outside by the number of its SPI. It is pending
  until it is acknowledged, as after a write to `GICD_ISPENDR`.

A machine can have a GICv3 instead. It is one device: the distributor, and from offset
0xa0000 on a redistributor of 128 KiB for each processor. Elsewhere in its range an
access is an external abort. Its CPU interface is in the system registers `ICC_*`, which
exist only in a machine that has one, and `ID_AA64PFR0_EL1` tells so. The values are
state of the controller and not of the processor, because interrupts depend on them. So
an instruction that acknowledges or ends an interrupt reports the active priorities as
registers that it has written, and only an instruction acknowledges: who looks at
`ICC_IAR1_EL1` from outside sees what a read would give, and changes nothing.

What the GICv3 does where the specification leaves a choice:

- It has one Security state (`GICD_CTLR.DS` is 1), affinity routing only, no LPIs and no
  interrupts for any one of several processors. `ICC_SRE_EL1` is always 7.
- Interrupts, priorities and least binary points are those of the GICv2. Group 0 is
  always an FIQ, and SGIs have to be enabled.
- Of what is UNPREDICTABLE, a write to `ICC_EOIR<n>_EL1` of an interrupt that is not the
  last one that was acknowledged gives up the highest priority in use all the same. One
  to `ICC_DIR_EL1` without `EOImode` has no effect.
- `GICR_ICFGR1` is 0 and cannot be changed: PPIs are level-sensitive.
- If `GICD_CTLR` disables a group, its interrupts do not count, and those of the other
  group come. If only `ICC_IGRPEN<n>_EL1` disables it, its most important interrupt hides
  what is less important, as in QEMU.
- An SPI for an affinity that no processor has stays pending and reaches nobody.
  `Interrupt_Routing_Mode` can be written and has no effect.
- While `GICR_WAKER.ProcessorSleep` is 1, which it is after a reset, a processor gets no
  interrupt and can acknowledge none.
- `CPU_ON` resets the CPU interface of the processor that it starts, and changes nothing
  in its redistributor.
- An access of a size that a register does not have reads as 0 and is ignored, as is one
  to an offset without a register.

What the board `virt` for AArch64 does, and `virt-gicv3`, which is the same with a
GICv3 at the address of the GICv2:

- The interrupts of the timers are 30 for the physical and 27 for the virtual one.
  The PL011 has SPI 1.
- There are eight places for disks of virtio-mmio version 2, with the SPIs from 16
  on. The first ones are filled first. A disk has done everything it is asked for
  in the step that asks, as that of the RISC-V board.
- Every `HVC` at EL1 calls the firmware by PSCI 1.1, whatever its immediate. A
  function it does not have gives -1.
- At the start only the first processor is on. `CPU_ON` starts another one at EL1
  with its registers as after a reset, except for `x0`, which has the last argument,
  and at once: `AFFINITY_INFO` never says that one is about to start. If it is on, the
  answer is -4, for a number that no processor has -2, and for a start without RAM or
  not at a multiple of 4 it is -9. `CPU_OFF` turns the caller off. If all are off, the
  machine stops, since nothing can start one again, and `lemu` says so.
- `HLT #0xF000` at EL1 calls a debugger by
  semihosting; an operation that LeMU does not have gives -1, and one that gives
  nothing leaves `x0` alone. At EL0 both are UNDEFINED.
- `SYSTEM_RESET` ends the program as `SYSTEM_OFF` does, with exit code 0. A restart
  would replace all of memory in one step, which no step can report. QEMU does the
  same with `-no-reboot`.
- `SYS_EXIT` and `SYS_EXIT_EXTENDED` end the program with its code if the reason is
  `ADP_Stopped_ApplicationExit`, and with 1 for any other.
- The devicetree is at the start of RAM, or if the program needs that place, near
  the end of the first RAM at a multiple of 2 MiB. If the program needs both, it is
  refused. `x0` has the address at the start.
- The `Image` of a Linux kernel is placed as its header says: `text_offset` behind the
  start of RAM, or 0x80000 if it has no `image_size`. The rest of `image_size` behind
  the file is zero. The devicetree is always near the end of RAM then, even where the
  offset leaves a gap. A header that says big-endian, or pages of 16 or 64 KiB, is
  refused, and so are values with which the kernel would wrap around. The bit for the
  placement is ignored. A compressed image is no kernel image.
- A RAM disk and a command line can be given to any program, and only the devicetree
  tells of them: `linux,initrd-start`, `linux,initrd-end` and `bootargs` in `/chosen`. The
  RAM disk begins at the first page behind the program, but not before half of the
  first RAM or its first 128 MiB, whichever is less, as in QEMU. If program, RAM disk
  and devicetree do not fit beside each other, the machine is refused. There is no
  `kaslr-seed` and no `rng-seed`, since nothing here is random.
- The PL011 sends and receives whether it is enabled or not, as there is no firmware
  that could have enabled it. Sending takes no time. No received character is lost.
  The timeout for received characters is over at once, so that a program that
  enables its interrupt hears of each character.
