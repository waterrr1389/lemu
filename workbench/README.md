# RVBranch in an ysyx or ICS workbench

AM's Makefiles run a program by calling `make run` in the directory that
`NEMU_HOME` or `NPC_HOME` names. The directories `nemu` and `npc` here take
that call and start `rvbranch` instead, so nothing in the workbench has to be
edited, built or committed:

```sh
cargo install --path crates/rvbranch-cli     # once, in the RVBranch directory

cd /path/to/am-kernels/tests/cpu-tests
make ARCH=riscv32-nemu run NEMU_HOME=/path/to/rvbranch/workbench/nemu
make ARCH=riscv32e-npc run NPC_HOME=/path/to/rvbranch/workbench/npc
```

`export NEMU_HOME=...` works as well. Course tracing, which records runs of
NEMU as commits, happens in NEMU's own Makefile and so does not see these runs.

Options of `rvbranch nemu` go into `RVFLAGS`, and `RVBRANCH` names the command
if it is not in `PATH`:

```sh
make ARCH=riscv32-nemu run NEMU_HOME=... RVFLAGS=--screen mainargs=v
make ARCH=riscv32-nemu run NEMU_HOME=... RVFLAGS="--limit 200M --screenshot now.png"
```

A build system that wants the path of an executable gets one of the scripts
here. For the Meson build of the workbench:

```sh
meson setup build-rvbranch --cross-file abstract-machine/cross/riscv32-nemu.ini \
    -Dnemu=/path/to/rvbranch/workbench/riscv32-nemu-interpreter
meson test -C build-rvbranch
```

## Compared with NEMU

- `-b`, `-l FILE`, `-e FILE` and the image mean the same. The log holds the
  first 10,000 instructions, as with NEMU's preset for its trace.
- Without `-b`, as with `make ARCH=riscv32-nemu debug`, commands are read. Those
  of NEMU's debugger work, and `help` lists many more; most of them go back in
  time. `make gdb` opens the same debugger, not GDB. No log is written then.
- `-d` and `-p` do not exist: `rvbranch` does not load another reference to
  compare itself with. The other way round, it can be the reference, see
  [differential testing](../crates/rvbranch-difftest/README.md).
- The exit code is 0 if the program ended with `a0 == 0`, and 1 otherwise.
- The serial line is standard output, not standard error, and it also passes on
  what is typed.
- The clock follows the number of executed instructions, 100 for each
  microsecond, so every run is the same. `--realtime` keeps it from running
  ahead of the real clock.
- There is no audio, disk or SD card.
