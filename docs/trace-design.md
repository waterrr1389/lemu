# Design: a running computer as an ordinary object

RVBranch treats a computer in the middle of a computation as a value a program
can hold, copy, change and compare. The experiment it exists for:

```text
run until something interesting
  -> snapshot
  -> fork several machines from that one past
  -> change a register, some memory or an outside input in each
  -> let each run on
  -> compare: where did they first differ, and what came of it?
  -> replay any of them exactly, or fork again
```

There are two front doors: a library to embed, and Studio to look with. The
library is useful without Studio, and everything Studio can find out must be
available to a program too: a test, a script or an agent asks the same
questions through the same functions.

The sections below state what exists. What is only an idea is collected under
[Candidates](#candidates), without a promise or an order.

## Four things that are easy to confuse

| | Is | Can continue running | Answers |
| --- | --- | --- | --- |
| `Machine` | one computer, now | yes | what is the state? |
| `Snapshot` | a machine set aside | yes, by forking it | nothing; it is a place to start from |
| `Recording` | a snapshot and the inputs that followed | yes, at any instruction in it | how do I get that state again? |
| `Trace` | what each instruction committed, indexed | yes, by rebuilding a machine from it | who wrote this, when, and from what? |

The difference matters for where data may come from. A snapshot or a recording
needs a machine that we execute. A trace only needs an observer: an RTL
simulation, real hardware or another emulator could produce one. Questions
such as "last write" work on any trace; "fork here" needs a machine. A view or
an API that needs only the former should not ask for the latter.

Our own `Trace` can do both: with the program's start state and its log of
writes it rebuilds the machine at any position, without executing anything.

## Semantics

**State and environment.** A machine's state is its registers, program counter,
and memory. What it printed is an effect, which a trace logs. Values arriving
from outside are not state: they are inputs, and a recording keeps them by the
instruction that consumed them. Same start and same inputs give the same run;
the host's clock, threads and file system must never be able to influence one.
A device added later has to be divided along that line: its registers and
queues are state and are copied by a fork, what it learns from the outside is
input and is logged.

**Position.** Time is counted in completed instructions. Position *p* is the
state after *p* of them, so a run of *n* has *n + 1* positions, and
instruction *i* leads from *i* to *i + 1*. Host time never appears. An
instruction that faults or lacks an input has not completed and changes
nothing.

**Fork.** A fork copies the whole state at a position. Parent and child then
share nothing observable; machines share memory pages until one side writes.

What a forked trace takes over differs by kind. Registers and memory are state,
so it has the parent's changes up to the fork position and none made later.
Inputs belong to the outside world, so it takes the parent's complete script,
including inputs changed in the parent, even when the fork goes back to before
they are read. The script is matched by read: the *k*-th read gets the *k*-th
value. Changing an input replaces that one value only. A forked machine has no
script; its caller supplies the inputs.

**History is a tree.** A trace made by a fork repeats the parent's steps up to
the change and then has its own, so it can be read, restored and forked like
any other. Nothing in the library knows a "main" run. Studio adds the names
and the parent links.

**Comparison.** Two runs are compared by position. The *shared* part is the
prefix of identical steps, up to the first differing edit; the *split* is the
last instruction both executed before their program counters part. Effects are
the differences between the end states. After the split, equal positions no
longer mean equal places in the program, so Studio does not compare registers
there side by side. Matching corresponding places again is a
[candidate](#candidates).

**Provenance.** A value's origin follows its last write backwards through plain
copies until something explains it: an input, a constant, the initial image, a
change made by the user, or a computation. At a computation, or a value pieced
together from several writes, it stops and lists the parts, because which of
them matters is the reader's question. Only data is followed, not the branches
that decided whether a write happened.

## Instruction sets

RV32IM is the first instruction set, not the subject. History, comparison and
Studio use 64-bit addresses and values, a length per instruction (so far always
4) and a `Target` that supplies word size, register names and disassembly. The
interpreter itself is plain RV32 code.

RV64 is expected next and needs its own registers and execution in the
interpreter plus a `Target`; positions, traces and views should not change.
There is deliberately no trait for architectures yet: one implementation does
not show where the boundary belongs. The second one will, and its cost is that
the machine type behind `Program` and the recorder, wrapped by the adapter in
`src/backend.rs`, has to become an enum or a parameter then.

## Independent core, compatible edges

The core owes nothing to NEMU's global state, Kconfig or build. That does not
rule out fitting into that world: a NEMU-like command line, a DiffTest shared
library and Meson integration can all be adapters on top of a machine object.
They live outside the core, and none may ask it for a global machine. Two small
conventions are built in: the input and console port, and `a0` as exit code.

## What works today

- Any number of independent machines per process, usable from several threads;
  copy-on-write snapshots and forks.
- RV32IM, ELF32 and flat images, a scripted word input and a console port.
- Recording and exact replay to any position. A guest fault discards a
  recording; a trace keeps the steps before it.
- Traces of up to two million instructions with last write, all writes, origin,
  call structure and backward search; forks from any position with a changed
  register, memory cell or input.
- Comparison of two traces: shared prefix, split, final registers and memory.
- Studio, a view over exactly these functions.

Known limits: a trace keeps every step in memory; there is no disk format; no
privileged mode, interrupts or clock; unaligned data accesses succeed.

## Candidates

Ideas worth keeping in mind when choosing between two otherwise equal designs.
None of them is implemented, and none justifies an abstraction in advance.

**Embedding.** Hundreds of machines exploring in parallel from one past, for
fuzzing or for an agent that tests ten explanations at once. Python and WASM
bindings; the core has no dependencies and no host calls, which keeps both
possible. A structured query interface for agents.

**Outside world.** A virtual clock counted in instructions, interrupts injected
at a position, deterministic device models. All of them are inputs in the
sense above, so they extend the log instead of adding a second mechanism.

**More of version control.** `bisect` over positions for a property that turns
false; naming and keeping states; storing a history tree with shared prefixes
on disk.

**Queries.** `reverse_until(condition)`, reverse breakpoints and queries over
steps ("stores to this page made by that function"). Longer runs need indexes
that are rebuilt from the recording for a window instead of a full trace.

**DiffTest without skipping.** A reference that cannot reproduce a device access
is usually given the design's whole state for that instruction, which gives up
checking the rest of it. With inputs injected, the reference can receive the
same response, execute the instruction itself, and be compared by address,
value and next program counter. The step record of a trace is the natural unit.

**One description of each instruction.** Execution, disassembly, dependency
analysis, a JIT and symbolic execution all restate the same semantics. Today
the interpreter and the operand decoder share only the immediate formats.
Whether one description can serve several uses without slowing down the
interpreter or obscuring it is an open question; a small experiment on a few
instructions should answer it before anything is rebuilt. Sail and QEMU's TCG
are the prior art to study.

**Aligning different runs.** Finding corresponding places after a split, or
between two builds of one program, or between RTL and a model. Call structure
is a better anchor than instruction counts.

**Sharing.** A file with program, inputs, edits and a position is enough to
reopen an experiment, because the run can be recomputed. Opened in a browser
it could stand in a bug report, an article or a course. This is mostly a
format and a WASM build, provided that execution stays deterministic across
versions of the interpreter.

**Seeing more.** Memory as a map over time, a data dependency graph, source
lines from DWARF, and one time axis that zooms from calls through instructions
to cycles and waveforms of an RTL simulation.

**Other sources and instruction sets.** RV64GC, AArch64, x86-64 or WASM as
machines; simulators and hardware as sources of traces only.

Prior art to learn from before building further: rr and Pernosco, QEMU
record/replay, Unicorn, Rerun, Instruments.
