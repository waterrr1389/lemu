# RVBranch

Run a RISC-V program, go back to any instruction, change something, and see
what would have happened. It comes as a Rust library without dependencies, a
small command line runner, and Studio, a desktop time-travel debugger for Linux
and macOS.

[docs/trace-design.md](docs/trace-design.md) explains the ideas behind it, what exists and
what is only planned.

## Studio

```sh
cd studio
cargo run --release --locked                      # built-in example
cargo run --release --locked -- path/to/prog.elf  # your program
```

Studio opens RV32IM ELF files and flat images. ELF symbols name functions and
variables; in a flat image, functions are found from the calls it makes.
Another program can be dropped on the window.

The program is recorded first, up to two million instructions. After that,
everything on screen follows the playhead:

- **Timeline.** Calls, written addresses, input and output, and every write to
  the selected value. Scroll to zoom from the whole run to single
  instructions; drag to move through time.
- **Cause.** Select a register or a word of memory. Studio shows the
  instruction that wrote it and follows copies back to an input, a constant, or
  a computation, whose operands can be followed further.
- **What if.** Press `E` to change the selected value. The program runs on from
  there as a new run, and the old one stays as it is. Runs can be forked again;
  a fork reads the same inputs as its parent, except for the one you change.
- **Compare.** Two runs are lined up on one time axis, with the place where
  their paths split and the final values that differ. Clicking a value leads to
  the instruction that wrote it.

| Key | |
| --- | --- |
| `←` `→` | one instruction back or forward (also `H` `L`) |
| `Shift` + `←` `→` | step over calls |
| `Shift` + `↑` `↓` | before or after the current call |
| `Enter`, `[` `]` | last write; previous and next write of the selection |
| `E` | change the selection and fork |
| `↑` `↓` | switch run |
| `D` | where the paths split |
| `G` | go to a step, symbol or address |
| `Backspace` | back to where you were |
| `?` | all keys |

The built-in example ([studio/demo/monitor.c](studio/demo/monitor.c)) is a
sensor monitor with a real bug. One frame announces a sample too many, nothing
seems to happen, and the last check fails thousands of instructions later.

On Linux, Studio needs a Vulkan driver. The macOS build is meant to work but
has not been tried yet.

## Library

`cargo run --example experiment` stops a program in the middle of its work,
continues it from there with a changed register, a changed word of memory and a
changed input, and then finds out why one of the results is wrong. The
essential calls:

```rust
let program = Arc::new(Program::load("monitor.elf", &bytes)?);

let main = program.symbols.find("main").unwrap().addr as u32;
let mut vm = program.machine();
vm.run_until(100_000, || 0, |vm| vm.pc() == main)?;
let past = vm.snapshot();
let mut other = past.fork();            // independent; pages are shared
other.set_register(10, 5);
other.run_until(100_000, || 0, |_| false)?;

let a = Trace::record(program);         // every step, indexed
let b = a.fork(4_000, Edit::Reg(10, 5))?;
let difference = compare(&a, &b);       // shared prefix, split, end states
let cause = b.last_write(Location::Reg(10), b.len());
```

A `Machine` runs, a `Snapshot` waits to be forked, a `Recording` holds inputs
and re-executes exactly, and a `Trace` answers questions about the past. Traces
use 64-bit addresses and values so that they do not depend on RV32.

## Command line

`cargo run --release -- prog.elf [more.bin ...]` runs each program in a fresh
machine, prints what it prints, and fails unless every one of them stops at
EBREAK with `a0 == 0`, the convention of AM. Without arguments it runs a small
self-checking fork and replay.

## The machine

RV32IM with 32 MiB of RAM at `0x80000000`. A flat image starts there, an ELF
file at its entry point. A word load from `0x10000000` reads the next input,
a byte store to it prints a character. Unaligned data accesses are allowed.
There are no privileged instructions, interrupts, clock or compressed
instructions; a program that uses them stops with a fault that names the
instruction.

## Development

`cargo test` covers the library and the command line. Studio is a separate
package with its own toolchain and dependencies: run `cargo test` in `studio/`
too.
