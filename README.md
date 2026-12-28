# LeMU

**English** · [日本語](README.ja.md) · [简体中文](README.zh-CN.md)

A reversible RISC-V emulator with branching timelines.

It is a library in which a computer is an ordinary value: run it, stop it
anywhere, copy it, change it, let the copies run on, and compare what became of
them. The command line, a desktop window, a web page and Python use the same
library.

- **Complete state in your hands.** Registers, control registers, memory,
  devices and time can be read and changed at any instruction. There is no
  global state, so one process can hold hundreds of independent machines.
- **Cheap copies.** Machines share memory until one of them writes to it.
  Forking three hundred futures from one instant is a normal thing to do.
- **Exact repetition.** Execution depends only on the state and on the inputs
  sent to it, never on the host's clock or files. The same inputs give the same
  run, down to the last bit.
- **A usable past.** An execution can keep its history at little cost. Go back
  to any instruction, ask who last wrote a value, and continue from there
  differently.
- **The specification first.** Conventions of other emulators are available as
  ready machines that you choose, not as deviations you discover.

RISC-V is the first architecture: RV32 and RV64, IMAFDC with Zicsr and Zifencei,
machine, supervisor and user mode, Sv32 and Sv39 address translation, physical
memory protection, traps and interrupts.

> **Status.** The library, the command line, the web page and Studio work today, and
> the interfaces still change. See [what is not there yet](#what-is-not-there-yet).

## Try it in a browser

```sh
rustup target add wasm32-unknown-unknown
web/build.sh
python3 -m http.server --directory web 8000
```

Open <http://localhost:8000>. The first program is a small system with a shell
and a bug: type `rename 1 primefinder`, watch the kernel panic, and find the
instruction that broke its task list. In Snake, pause and click a pixel to see
what drew it. In xv6, type a few commands and click one of them above the
console: you are back before it was typed and can type another, and both futures
are kept. [More about the page](web/README.md).

## Run a program

```sh
cargo install --path crates/lemu-cli      # Rust 1.95 or newer
lemu run program.elf
```

The terminal is the machine's console, and the exit code is the program's. The
machine follows from the file; `--machine` chooses another one, and
`lemu run --help` lists them.

Programs for [Abstract Machine](https://github.com/NJU-ProjectN/abstract-machine)
run as they are, with keyboard and screen in the terminal:

```sh
lemu run snake-riscv32-nemu.elf --screen
lemu run litenes-riscv32-nemu.elf --limit 400M --screenshot litenes.png
```

Operating systems run on `virt`, a machine with the devices and addresses of
QEMU's. [xv6](https://github.com/mit-pdos/xv6-riscv) is included and is at its
shell in about a second:

```sh
lemu run web/programs/xv6/kernel --disk web/programs/xv6/fs.img
```

The disk belongs to the machine, so the file never changes, and every fork and
every position in the past has a disk of its own.

Linux runs too, up to a distribution: [Alpine](crates/lemu/tests/alpine/README.md)
with its own packages, such as Python and SQLite. A script builds the kernel and
the disk, since they are not in this repository.

`lemu nemu` takes the options of NEMU, so that AM's Makefiles can call it
in NEMU's place.

## Find out what happened

`lemu debug` runs a program under commands, with Ctrl+C to pause it. Every
run is recorded, so it goes backwards as well as forwards. The bug of the small
system on the web page, found and repaired without starting again:

```text
$ lemu debug web/programs/system-nemu.elf
(main at 0) continue 1M
(main at 1,000,000) print *(tasks+0x101c)          the pointer to the next task
0x80003028 = 2147495976 = -2147471320 <tasks+0x2028>
(main at 1,000,000) send rename 1 primefinder\n
(main at 1,000,000) continue
kernel panic: exception 5 at 0x800002f4, address 0x00726570
(main at 1,001,342) last *(tasks+0x101c)           who wrote it last?
At 1,000,726: 0x80000d38 <rename+0x8>            sb a2, 0(a0)
wrote 0x0 to 0x8000201f (1 byte)
(main at 1,001,342) goto 1000727
(main at 1,000,727 of 1,001,342) set *(tasks+0x101c) = 0x80003028
This is another future now. The one before the change is `main.2`.
(main at 1,000,727) continue 1M                    and the system lives on
```

`stack` shows the calls that led somewhere, `origin` where a value came from,
copy by copy, and `save FILE` keeps the whole run for later or for others.
`blickwinkel` shows all machines from above, and where each left another.
`help` lists the commands. `lemu run --debug` opens the debugger when the
program has ended, and `lemu run --save FILE` keeps the run for it. Without
`--batch`, `lemu nemu` opens it too, and it knows the commands of NEMU's
debugger.

An operating system and its programs have their names in further files:

```sh
lemu debug linux.elf --disk disk.img --symbols vmlinux --user-symbols init
```

Then `break start_kernel` and `break init:main` work, and `stack` leads from the
driver of the disk through the system call into the program that made it.
Programs share addresses, so the names of one count only in a process whose
memory holds its code; elsewhere an address stays bare. `help add-symbols` says
more.

## Let a program or an agent do it

`lemu serve` offers the same things to programs: load, run, stop, inspect,
change, go back, fork, compare. It reads requests as lines of JSON and answers
each with one line:

```text
{"id": 1, "method": "load", "params": {"path": "program.elf"}}
{"id": 2, "method": "run", "params": {"stops": ["watch *counter"]}}
{"id": 3, "method": "origin", "params": {"location": "a0"}}
```

The method `help` describes all others. It is also a server of the
[Model Context Protocol](https://modelcontextprotocol.io), so an agent gets the
tools when its configuration names the command:

```json
{"mcpServers": {"lemu": {"command": "lemu", "args": ["serve"]}}}
```

## Use it from Python

```sh
pip install ./bindings/python
python bindings/python/examples/fuzz.py
```

The example forks 400 machines from one instant, sends each another input, and
names the instruction behind those that panic, in about a second.
[More about the bindings](bindings/python/README.md).

## Check a RISC-V design

`crates/lemu-difftest` is a reference to run beside a design in simulation.
It can replace the shared library of NEMU or Spike. Through its own interface it
takes the design's device reads and interrupts as inputs and still executes and
checks every instruction, where others skip.
[More about differential testing](crates/lemu-difftest/README.md).

## Use it as a library

```rust,no_run
use lemu::{Computer, Input, Program, Stop};

let program = Program::load("kernel.elf", &std::fs::read("kernel.elf")?)?;
let schedule = program.symbols.find("schedule").ok_or("no such symbol")?.addr;

// Run to an interesting instant and set it aside.
let mut machine = program.machine()?;
let stop = machine.run_until(10_000_000, |m| m.pc() == schedule);
assert_eq!(stop, Stop::Met);
let past = machine.snapshot();

// Two futures of the same past.
let (mut timer, mut external) = (past.fork(), past.fork());
assert!(timer.send(Input::Interrupt(7)));
assert!(external.send(Input::Interrupt(11)));
timer.run(1_000_000);
external.run(1_000_000);
println!("{:#x} {:#x}", timer.pc(), external.pc());

// Neither touched the past, nor the other.
assert!(machine == past.fork());
# Ok::<(), Box<dyn std::error::Error>>(())
```

The library has no dependencies and no `unsafe` code. An `Observer` hears of
every instruction, register write, memory access and trap; a run without one
does not pay for it.

## How it is checked

`cargo test --workspace` runs the programs of
[riscv-tests](https://github.com/riscv-software-src/riscv-tests) for both
register widths, including those for supervisor mode and virtual memory. Slower
checks run on request:

```sh
# random programs against QEMU after every step; needs qemu-system-riscv32 and 64
cargo test --release --test lockstep -- --ignored
# the devices of `virt` against QEMU's
cargo test --release --test devices -- --ignored
# a pointer broken a billion steps before the panic, found and repaired
cargo test --release --test long_run -- --ignored --nocapture
```

## What is not there yet

- Vectors, which some Linux distributions want. [Alpine](crates/lemu/tests/alpine/README.md)
  does without and runs from its own packages.
- A network card.
- More than one hart.
- A second architecture. AArch64 is next.

## Studio

`studio/` holds a desktop window that operates a live machine: run, pause and
step it, type to it, change it, look back while it goes on, branch off from any
point of its past, and compare what became of the branches.

```sh
cd studio
cargo run --release --locked                      # choose an example, such as xv6
cargo run --release --locked -- path/to/prog.elf
cargo run --release --locked -- kernel fs.img      # an operating system and its disk
cargo run --release --locked -- linux.elf disk.img --symbols vmlinux --user-symbols init
```

The last line adds the names of a kernel that another file loads, and of a program
that it runs. A breakpoint in such a program stops in its processes only.

On Linux it needs a Vulkan driver. It has not been tried on macOS.

## More

- [Architecture](docs/architecture.md): the rules that everything relies on.
- [History](docs/history.md): recording, going back, and what the answers mean.
- [Contributing](CONTRIBUTING.md)
- [Changelog](CHANGELOG.md)

Licensed under either [MIT](LICENSE-MIT) or [Apache 2.0](LICENSE-APACHE), at
your option.

## The name

LeMU (レミュウ) is the underwater park in the visual novel *Ever17*, a story of
time and points of view, and its name ends the way *emulator* begins.
*Blickwinkel* is German for a point of view. This is an independent project
without any connection to the makers of the game.
