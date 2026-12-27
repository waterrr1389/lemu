# Changelog

The format follows [Keep a Changelog](https://keepachangelog.com), and versions
follow [Semantic Versioning](https://semver.org). Before 1.0, a minor version
may change the interface.

## Unreleased

### Added

- Floating point (F and D) with the results and flags of IEEE 754 on every host.
  It is there for programs built to pass numbers in its registers and on the
  machine `virt`, or if `Config::float` says so.
  The debugger shows its registers as numbers (`floats`) and sets them
  (`set fa0 = 1.5`).
- A deterministic RISC-V machine as a value: RV32 and RV64 IMAC, machine,
  supervisor and user mode, Sv32 and Sv39, physical memory protection, traps,
  interrupts, and a clock that follows the step count.
- Cheap snapshots and forks, and observers of everything an instruction does.
- Ready machines for programs built for AM on NEMU and on NPC.
- A machine for operating systems, `virt`, with the addresses of QEMU's: interrupt
  controller, 16550 serial line, virtio disk and devicetree. It boots xv6 and Linux,
  also a distribution, Alpine. The
  disk belongs to the machine: every fork and every past state has its own
  (`--disk` on the command line, `disk=` in Python).
- `rvbranch run`, `rvbranch nemu`, and `rvbranch debug`, which goes backwards too.
- Names from further ELF files, such as `vmlinux`, and names of user programs
  that count only in their own processes (`Symbols::add`, `Symbols::add_program`,
  `--symbols` and `--user-symbols`).
- A reference for differential testing that takes a design's device reads and
  interrupts as inputs (`crates/rvbranch-difftest`). It checks floating point
  with its flags, for designs with F and D or F alone.
- Studio operates live machines and branches off from any point of their past.
- Disassembly, and loading of ELF files and flat images with their symbols.
- `Execution` and `Recording`: a machine that keeps its past in sparse
  snapshots, can be restored at any position, forked there, and searched
  backwards for the last write, access or breakpoint.
- A web page that runs programs, goes back in their past, finds what wrote a
  register, a word or a pixel, and shares an instant as a link (`web/`).
- Python bindings that run hundreds of forks in parallel and answer questions
  about their past (`bindings/python`).
- `Saved`, an execution as bytes: whoever opens them has the whole past.
- `Recording::search`, `Repeat` and `Saved::opening` do in parts what takes long,
  for callers with a single thread. The web page shows their progress and lets
  the person cancel.
- Observers and `Step` tell what moves between a disk and memory, and
  `Sought::Disk` finds the step that wrote to a place on the disk.
- The web page shows the disk and what wrote it, goes back to before a line was
  typed, keeps the future that a change in the past leaves, and finds the last
  and the next run of a function. It shows the calls that led to an
  instruction, names the programs of xv6 and shows floating point registers. It
  runs Linux from files.

### Changed

- Searches for a write to memory skip everything between two snapshots that
  share the page.
- `Trace` indexes a window of a recording instead of a whole run from its start.
  It works for RV64, traps and threads, grows with a live machine, and gives the
  origin of a value and the call structure as before.
- `compare` takes two recordings of any length.
