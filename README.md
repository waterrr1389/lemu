# LeMU

**English** · [日本語](/README.ja.md) · [简体中文](/README.zh-CN.md)

A reversible emulator of RISC-V and AArch64 with branching timelines.

LeMU is a library that represents a computer as an ordinary value. A machine can
be stopped at any instruction, inspected, modified, copied, rewound and compared
with others. A command line, a desktop application, a web page and Python
bindings are built on the same library.

## Features

- **Full state access.** Registers, control registers, memory, devices and time
  can be read and modified at any instruction. There is no global state; one
  process can hold hundreds of independent machines.
- **Inexpensive forks.** Memory is shared between machines until it is written.
- **Deterministic execution.** A run depends only on the state of the machine
  and on its inputs, never on the clock or the files of the host. Equal inputs
  produce identical runs.
- **Reverse execution.** A recorded run can be returned to any instruction,
  searched for the last write of a value, and continued from there with
  different inputs or state.
- **Several harts.** Up to eight harts take turns, and their order is part of the
  state. A race between them happens again in every replay of the run, at the
  same instruction.
- **Conformance.** The specification defines the behaviour. Conventions of
  other emulators are available as separate machine configurations.

Supported for RISC-V: RV32 and RV64; IMAFDC, Zicsr and Zifencei; machine,
supervisor and user mode; Sv32 and Sv39 address translation; physical memory
protection; traps and interrupts; up to eight harts. xv6, Linux and Alpine Linux
run on it, with one hart or several.

Supported for AArch64: the integer instructions of Armv8.0 with CRC32 and LSE;
floating point and Advanced SIMD of Armv8.0; EL0 and EL1; address translation with
pages of 4 KiB; exceptions, the Generic Timer and the interrupts of a GICv2 or a
GICv3; up to eight harts. A port of xv6,
[a small Linux](/crates/lemu/tests/aarch64-linux/README.md) and
[Alpine Linux](/crates/lemu/tests/aarch64-alpine/README.md) run on it, with one
hart or several.

> **Status.** All components are usable. Interfaces may change before 1.0. The
> library and the command line are tested on Linux and macOS; the other
> components on Linux only. See [Limitations](#limitations).

## Quick start

Install the command line and boot the included xv6:

```sh
cargo install --path crates/lemu-cli      # Rust 1.95 or newer
lemu run web/programs/xv6/kernel --disk web/programs/xv6/fs.img
```

Alternatively, build the web page:

```sh
rustup target add wasm32-unknown-unknown
web/build.sh
python3 -m http.server --directory web 8000
```

Then open <http://localhost:8000>. See [web/README.md](/web/README.md).

## Running programs

`lemu run` connects the terminal to the console of the machine and returns the
exit code of the program:

```sh
lemu run program.elf
lemu run snake-riscv32-nemu.elf --screen
lemu run litenes-riscv32-nemu.elf --limit 400M --screenshot litenes.png
lemu run kernel/kernel --disk fs.img --harts 4 --save run.lemu
```

`--harts` sets the number of harts, and `--turns` and `--seed` change the order in
which they run. `--save` writes the whole run to a file, which `lemu run`,
`lemu debug`, `lemu gdb` and Studio open again.

The machine is selected from the file, or with `--machine`. `lemu run --help`
lists the available machines:

- `nemu` and `npc` run programs built for
  [Abstract Machine](https://github.com/NJU-ProjectN/abstract-machine).
- `virt` provides the devices and the memory map of the QEMU machine of that
  name, and runs operating systems such as
  [xv6](https://github.com/mit-pdos/xv6-riscv) and Linux. The disk is part of
  the machine: the image file is never modified, and every fork has its own.

A program for AArch64 is an ELF file or the `Image` of a Linux kernel. Its machine
is `virt`, with the devices and the memory map of QEMU's machine of that name for
AArch64, or `virt-gicv3`, the same with a GICv3 instead of a GICv2. `lemu run`,
`lemu debug`, `lemu serve` and `lemu gdb` take it as they take a program for
RISC-V, with `--disk`, `--harts` and `--save` as well. `--initrd` gives a kernel its
RAM disk, and `--append` its command line:

```sh
lemu run Image --initrd initrd.cpio --append console=ttyAMA0
```

Scripts to build [Linux](/crates/lemu/tests/linux/README.md) and
[Alpine Linux](/crates/lemu/tests/alpine/README.md) for RISC-V, and
[Linux](/crates/lemu/tests/aarch64-linux/README.md) and
[Alpine Linux](/crates/lemu/tests/aarch64-alpine/README.md) for AArch64, are included. `lemu nemu`
accepts the options of NEMU and can replace it in the Makefiles of AM; see
[workbench/README.md](/workbench/README.md).

## Debugging

`lemu debug` records the whole run and moves in both directions. The following
session locates the instruction that corrupted a pointer, repairs the pointer,
and continues without a restart:

```text
$ lemu debug web/programs/system-nemu.elf
(main at 0) continue 1M
(main at 1,000,000) print *(tasks+0x101c)
0x80003028 = 2147495976 = -2147471320 <tasks+0x2028>
(main at 1,000,000) send rename 1 primefinder\n
(main at 1,000,000) continue
kernel panic: exception 5 at 0x800002f4, address 0x00726570
(main at 1,001,342) last *(tasks+0x101c)
At 1,000,726: 0x80000d38 <rename+0x8>            sb a2, 0(a0)
wrote 0x0 to 0x8000201f <tasks+0x101f> (1 byte)
(main at 1,001,342) goto 1000727
(main at 1,000,727 of 1,001,342) set *(tasks+0x101c) = 0x80003028
This is another future now. The one before the change is `main.2`.
(main at 1,000,727) continue 1M
```

| Command | Function |
| --- | --- |
| `last` | find the last write of a value |
| `origin` | trace a value back through every copy |
| `stack` | show the active calls |
| `goto` | move to any position of the run |
| `fork`, `compare` | copy a machine, and compare two of them |
| `blickwinkel` | show the timelines of all machines and where they part |
| `save` | write the whole run to a file |

`help` lists all commands. Symbols of a kernel and of its user programs are
loaded from separate files:

```sh
lemu debug linux.elf --disk disk.img --symbols vmlinux --user-symbols init
```

Symbols of a user program apply only to processes that run it. See
`help add-symbols`.

### With GDB

`lemu gdb` is a server for GDB, in the place of QEMU's. GDB knows the source,
the variables and the types; LeMU adds the way back. All the reverse commands of
GDB work, and a watchpoint with `reverse-continue` stops at whoever wrote a
value last:

```sh
lemu gdb kernel/kernel --disk fs.img
riscv64-linux-gnu-gdb kernel/kernel -ex 'target remote :1234'      # in another terminal
```

For a program for AArch64, connect a GDB for that architecture, such as
`aarch64-linux-gnu-gdb`.

A change in the past begins another future, and `monitor` passes commands such
as `last` and `origin` to LeMU. However GDB leaves, even by `kill`, the machine
is kept with its past for the next one; `monitor quit` ends it.

With `--harts`, or in a saved run of several harts, each hart is a thread of GDB.
Going back moves all of them, so a race can be followed from the panic to the hart
that came in between.

[Debugging xv6 with GDB](/docs/xv6.md) is a guide for students of MIT 6.1810;
[xv6 in VS Code](/docs/vscode.md) has the configuration for the editor.

## Automation

`lemu serve` exposes the same functions to other programs. It reads one JSON
request per line and writes one line in response:

```text
{"id": 1, "method": "load", "params": {"path": "program.elf"}}
{"id": 2, "method": "run", "params": {"stops": ["watch *counter"]}}
{"id": 3, "method": "origin", "params": {"location": "a0"}}
```

The method `help` describes all methods. The command is also a server of the
[Model Context Protocol](https://modelcontextprotocol.io):

```json
{"mcpServers": {"lemu": {"command": "lemu", "args": ["serve"]}}}
```

It is listed in the [MCP Registry](https://registry.modelcontextprotocol.io) as
`mcp-name: io.github.waterrr1389/lemu`.

## Python bindings

```sh
pip install ./bindings/python
python bindings/python/examples/fuzz.py
```

The example forks 400 machines from one position, sends each a different input,
and reports the instruction that caused the failures. A machine is for RISC-V
or for AArch64, as its program is. A Linux kernel for AArch64 is a program, too, with
its RAM disk as `initrd` and its command line as `append`. See
[bindings/python/README.md](/bindings/python/README.md).

## Differential testing

`crates/lemu-difftest` is a reference model for RISC-V designs in simulation. It
can replace the shared library of NEMU or Spike. Its own interface takes device
reads and interrupts of the design as inputs, so that instructions which access
devices are checked instead of skipped. See
[crates/lemu-difftest/README.md](/crates/lemu-difftest/README.md).

## Library

```rust,no_run
use lemu::{Computer, Program, Stop, riscv::Input};

let program = Program::load("kernel.elf", &std::fs::read("kernel.elf")?)?;
let schedule = program.symbols.find("schedule").ok_or("no such symbol")?.addr;

// Run to an interesting instant and set it aside.
let mut machine = program.machine()?;
let stop = machine.run_until(10_000_000, |m| m.pc() == schedule);
assert_eq!(stop, Stop::Met);
let past = machine.snapshot();

// Two futures of the same past.
let (mut timer, mut external) = (past.fork(), past.fork());
assert!(timer.send(Input::Interrupt { hart: 0, cause: 7 }));
assert!(external.send(Input::Interrupt { hart: 0, cause: 11 }));
timer.run(1_000_000);
external.run(1_000_000);
println!("{:#x} {:#x}", timer.pc(), external.pc());

// Neither touched the past, nor the other.
assert!(machine == past.fork());
# Ok::<(), Box<dyn std::error::Error>>(())
```

The library has no dependencies and contains no `unsafe` code. An `Observer`
receives every instruction, register write, memory access and trap; runs without
an observer carry no overhead for it.

## Studio

`studio/` contains a desktop application that controls a running machine and
displays its state, its history and its branches:

```sh
cd studio
cargo run --release --locked                      # choose an example, such as xv6
cargo run --release --locked -- path/to/prog.elf
cargo run --release --locked -- kernel fs.img      # an operating system and its disk
cargo run --release --locked -- --harts 4 kernel fs.img
cargo run --release --locked -- failed.lemu         # a run that `lemu run --save` wrote
cargo run --release --locked -- Image --initrd initrd.cpio --append console=ttyAMA0
cargo run --release --locked -- linux.elf disk.img --symbols vmlinux --user-symbols init
```

The last command adds the symbols of a kernel that another file loads, and of a
user program. Programs and saved runs for AArch64 open in the same way, and the one
before starts a kernel for AArch64 with its RAM disk and its command line. A Vulkan
driver is required on Linux.

## Testing

`cargo test --workspace` includes
[riscv-tests](https://github.com/riscv-software-src/riscv-tests) for both
register widths, and programs for AArch64 with the output that QEMU gave for
them. Longer tests are run on request:

```sh
# random programs against QEMU after every step; needs qemu-system-riscv32 and 64
cargo test --release --test lockstep -- --ignored
# the devices of `virt` and `virt-gicv3` against QEMU's; needs qemu-system-riscv64 and aarch64
cargo test --release --test devices -- --ignored
# random programs for AArch64 against QEMU after every step; needs qemu-system-aarch64
cargo test --release --test aarch64_lockstep -- --ignored
# a pointer broken a billion steps before the panic, found and repaired
cargo test --release --test long_run -- --ignored --nocapture
```

## Limitations

- No vector extension for RISC-V.
- No network device.
- The web page knows only one hart.
- For AArch64, of what Armv8.0 leaves optional and of later versions, only CRC32 and
  LSE. So there are no cryptographic instructions, no arithmetic in half precision
  and no SVE.
- `lemu nemu` and differential testing are for RISC-V only.
- Windows is not supported.

## Documentation

- [Architecture](/docs/architecture.md)
- [Recording and history](/docs/history.md)
- [Debugging xv6 with GDB](/docs/xv6.md)
- [xv6 in VS Code](/docs/vscode.md)
- [Contributing](/CONTRIBUTING.md)
- [Changelog](/CHANGELOG.md)

## License

Licensed under either [MIT](/LICENSE-MIT) or [Apache 2.0](/LICENSE-APACHE), at
your option.
