# Architecture

RVBranch is a library that controls, observes, copies and reproduces a computer
completely. A computer is an ordinary value. The command line, Studio, the
DiffTest reference, the bindings and agents are all users of this library, and
none of them has access that the others lack.

## Layers

```text
Studio   command line   DiffTest .so   Python   browser
------------------------------------------------------- public API
history      recordings, traces, reverse execution, comparison
computer     Computer, Observer, Snapshot, Stop
machines     riscv, ...        each with its devices
memory       copy-on-write RAM
```

Each layer knows only those below it. History is written against `Computer` and
works for every instruction set; a machine knows nothing about history.

## Rules that everything relies on

**A machine is deterministic.** Its state and the inputs sent to it decide
everything. No code below the public API reads the host's clock, files, random
numbers or environment. Time inside a machine follows from the step count.

**Position is the step count.** A step executes one instruction or takes one
interrupt. Position *p* is the state after *p* steps. Inputs and edits happen
at a position, before the step that follows it.

**Everything from outside is an `Input`.** What a device has received is state
and is copied by a fork. What has not arrived yet belongs to the environment.
An instruction that needs a value from outside does not complete; the machine
stops with `Waiting` and is unchanged until an answer is sent.

**Effects are reported once.** An `Observer` hears what an instruction did from
the code that did it. Nothing else decodes an instruction to find out what it
accessed. Without an observer this costs nothing.

**An instruction is defined once.** Its encoding is a row in
`riscv/inst.rs`, its meaning an arm in `riscv/semantics.rs`. `execute` is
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
- Misaligned loads and stores succeed in RAM.
- An exception whose handler cannot be fetched stops the machine with `Fault`.
  The architecture would trap forever at that point.
