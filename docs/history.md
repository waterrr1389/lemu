# History

How a run is recorded, searched and continued differently, and what the answers
mean. The code is in `crates/lemu/src/history`; it is written against
`Computer` and knows no instruction set. The rules in
[architecture.md](architecture.md) come first.

## Five things that are easy to confuse

| | Is | Can run on | Answers |
| --- | --- | --- | --- |
| `Machine` | one computer, now | yes | what is the state? |
| `Snapshot` | a machine set aside | yes, by forking it | nothing; it is a place to start from |
| `Execution` | a live machine with its past and what will arrive | yes | everything below, up to now |
| `Recording` | the past of an execution | no, but `at` gives a machine for any position | how was it then? who did it? |
| `Trace` | a window of a recording, executed again and indexed | no, but `machine` gives one | who wrote this, when, and from what? inside which call? |

A recording answers by executing again, and works after billions of steps. A
trace answers at once, costs memory for every step, and is made for a window.

## Positions and events

Position *p* is the state after *p* steps, with everything that arrived there.
A run from 0 to *n* has *n + 1* positions, and the step *from* position *i*
leads to *i + 1*. "Step 5" always means the step from position 5.

What comes from outside is an **event**: an *input*, which the machine receives
by the rules of its architecture, or an *edit*, a change made by hand. The first
state, the events with their positions, and the last position are enough to have
the whole recording again (`Execution::repeat`).

## Forks

`fork_at(p)` gives an execution of its own that has the same past. State and
environment are treated differently:

- Registers, memory and devices are state. The fork has them as they were at
  *p*, with the edits made up to there and none made later.
- Inputs belong to the environment. What the parent received later is scheduled
  for the fork at the same positions, including what arrived at *p* itself after
  the last edit there, and so is what the parent still expects.
- Answers are matched by read: the *k*-th read gets the *k*-th answer, wherever
  it happens. `replace_answer` changes one and leaves the others. A bus error
  is an answer, too. One that was meant to refuse a store goes to a read
  instead if a changed fork comes to a read first.
- A program that sleeps until an interrupt cannot reach a later position by
  itself, so the next scheduled input reaches it in its sleep.

A fork that nobody changes therefore repeats its parent exactly.
`forget_schedule` drops what is scheduled, to decide about the inputs live.
Nothing marks a run as the main one; a fork can be searched and forked like any
other.

## Snapshots

A recording takes a snapshot every few million steps, less often if the program
writes much memory between them. Snapshots share the pages that did not change.
When there are more than 512, or when they need more memory than
`Recording::set_memory` allows, the one is dropped whose absence costs least:
the replay it would cause, in proportion to how far back it is. So a step back
from the present takes milliseconds after any number of steps, and a position
long ago takes longer the longer ago it is.

The first and the last snapshot always stay. `lemu run` without `--debug` and
`lemu nemu --batch` keep only these two, with a limit of nothing, because nobody
goes back in such a run and `--save` writes the events alone.

Going back step by step would take that time again and again. `Nearby` is for
questions about places that are close to each other: on the way to a position it
leaves copies, each at half of the distance that remained. The next questions
start from the last one before them, and new copies are made where those are used
up. So only the first one takes milliseconds, and there are at most 64 copies,
which share their memory.

It is no part of a recording or its meaning: every answer is the one that the
recording itself gives, only sooner, and nothing of it is saved. It belongs to
whoever looks around, and to one recording, which may grow. A fork has another
recording and needs another `Nearby`.

`Recording::replayed` counts the steps that answers have cost. Tests of speed
compare that number, which does not depend on the host.

The ignored test `long_run` goes through two billion steps of a program that
fills 1 MiB again and again, and prints what it takes. On a desktop with 16
processors (Ryzen 9 7940HX) that did other work, too, it reached the end in 7 to
9 seconds. The process had then used 491 MiB at most (`VmHWM` of Linux): 478
snapshots, with 1 MiB each that the program had changed. A longer run takes
little more, because no more than 512 snapshots are kept, and they may take 1 GiB
unless `set_memory` says otherwise. Finding the last write one billion steps back took
0.03 seconds, and one step back from the end 2.5 milliseconds.

A search backwards needs memory of its own: each thread executes a stretch on a copy
of the machine, which grows by the pages that change there, at most to the size of the
RAM. A run of 12.8 billion steps of xv6 with 4 harts and 128 MiB of RAM, which changes
most of that again and again, took `lemu debug` 795 MiB to open. After a search through
all of it that was at most:

| Threads | 1 | 2 | 4 | 8 |
| --- | --- | --- | --- | --- |
| MiB | 817 | 850 | 883 | 948 |

A recording and a search take at most the first state of the machine, the limit for the
snapshots, and the RAM once for each thread. The machine itself and copies close to the
position that is looked at come on top, and each future after a change in the past has a
limit of its own. There are as many threads as
the process may use processors, so `taskset -c 0,1 lemu gdb ...` makes do with less
memory, and takes longer.

Recording costs that program little: about 2 % more processor cycles in the best
and the median of five runs each, `Machine::run` against `Execution::run`, which
is less than single runs differ (up to 17 %). `perf stat -e cycles:u` does not
count the kernel's work for new pages; by the clock the median was 5 % longer.
It depends on how much memory a program keeps changing. The times that
`long_run` prints with and without a recording are further apart, because it
also checks a condition at each step while it records.

## Searching backwards

The stretch between two snapshots is executed again from its start, and the last
hit in it counts. Stretches are searched from the end, several at once if there
are processors for them. One stretch is the work of one thread, so a recording with
few snapshots gains less from more processors.

- `last_write` tells which step or edit gave a location its value. A write of
  the value already there counts. For memory, any byte of it counts.
- `last_hit` finds the last breakpoint or watched access; `rfind` the last
  position for which any condition on the machine holds.
- `look_back` takes an observer of the caller's own for each stretch, for whatever else
  is to be found. The debuggers search with it. If it is cancelled, it tells from
  which position on everything was searched.
- With `with_progress`, another thread can follow a search and cancel it. A
  cancelled question has the answer `None`, never a wrong one.
- `search` looks in parts for the last write, also one to the disk, the last
  execution of an instruction or the last trap. It is for callers with a single thread, such as
  a web page. `Repeat` and `Saved::opening` build an execution again in parts.

A search for a write to memory skips the stretches in which nothing wrote to its
page. The snapshots tell: the first write after one gives the machine a page of
its own, so a page that two snapshots share was not written in between.

Steps are counted when they complete. An instruction that waits for an answer,
or that stops the machine with a fault, has not happened.

What a step did belongs to the hart that made it. After the step, the machine may
be about to go on with another one. So whoever reads the machine to learn what a
step did remembers the hart from before. Only one thing can change it in between: if all
harts sleep and an input wakes another one, `Observer::hart` tells whose step comes
now, and `Observer::stop` is asked again at the same position, about the step of that
one. Otherwise an observer is asked only once about each position.

One effect of a step is on another hart: a hart that was off can be started, which
`Observer::start_hart` tells. All registers of the started one were last written by
that step, and its calls begin there.

Running, forking, replaying and searching work for any number of harts, and so do
calls, traces, breakpoints, comparisons and saving.

A position belongs to the hart that makes the step from there. A breakpoint is met
where a hart is about to execute the instruction, not where it arrives and loses its
turn. In a trace, `frames` gives the calls of one hart, and steps over and out lead to
positions from which the same thread makes a step.

Each hart has a stack of calls that it is in. Threads that wait belong to no hart: the
one that switches to a thread goes on with its calls, whoever made them. This needs
the first hart to have left the thread, by its return from the trap or its switch,
before another one takes it. In a kernel that lets go of a thread earlier, its calls
may be lost, and a step over one may not end.

A `Stepper` stays with the thread that it began in. So a step over a call that puts
its thread to sleep ends when the call returns, perhaps on another hart.

Memory is asked about by physical address, because a program may use a place
under several others. `Computer::translate_of` tells what an address means to a
hart at some position. What the machine writes besides the instruction, such as marks in page
tables or the data of a disk, belongs to the step in which it happens. `Step::disk`
tells which bytes moved between disk and memory, so that data can be followed
from one to the other.

## Traces

A trace has no answer for what happened before its window, and says so: the last
write is `Earlier`, not `Initial`; a call that was entered before is `partial`,
which means that its callers are unknown until it returns to them.

**Origins.** `origin` follows a value back through plain copies until something
explains it: an input, a device, a constant, the initial memory, an edit, or a
computation. At a computation, or a value pieced together from several writes,
it stops and lists the parts, because which of them matters is the reader's
question. Only data is followed, not the addresses or branches that decided
whether a write happened.

What an instruction does with values is not stated a second time for this. The
semantics in `riscv/semantics.rs` are executed with values that know where they
came from. A few pairs of instructions that make one value, such as the two
halves of an address, are recognized where that happens.

**Calls.** The call structure is recovered from the jumps that were made, by the
conventions of the ABI. Tail calls follow at the same depth, and `longjmp`
unwinds to where it lands. A trap adds its handler to the stack it interrupted.
If the handler returns with another stack pointer than what it interrupted had,
it has switched threads: the interrupted stack is set aside under its stack
pointer, and returning with that one brings it back. This follows the threads of
AM's yield-os and of RT-Thread.

A trace knows only the calls in its window. `Recording::call_stack` finds the
callers of any position without an index, by listening to the whole run up to
there. That takes about twice as long as running it did. `calls_at` does the same
in parts.

Kernels such as xv6 and Linux switch without a trap, by a function that stores
one stack pointer, loads another, and returns. So a return with another stack
pointer than the call had leaves the thread, unless one of the open calls was
made with it, which is a `longjmp`. In a frame, `call` is the step that entered
it; `start` is later if the thread was left in between.

## Comparing

`compare` takes two recordings, by position. They are *shared* up to the first
event that is not in both, since equal states with equal events stay equal. The
first step with another effect is where they *diverged*; the *split* is the last
step both executed before their paths part. After the split, equal positions no
longer mean equal places in the program.

`compare_machines` lists what differs between two machines now.

## Ideas

Worth keeping in mind when choosing between two otherwise equal designs. None of
them justifies an abstraction in advance.

- Finding corresponding places after a split, or between two builds of one
  program, or between a design and its model. Call structure is a better anchor
  than instruction counts.
- `bisect` over positions for a property that turns false.
- Traces from other sources, such as an RTL simulation or hardware. They need
  only an observer, not a machine that can be executed.
- Memory as a map over time, and one time axis that zooms from calls through
  instructions to the waveforms of a simulation.
