# Programs for the tests of `lemu gdb`

`ledger.elf` is what most of `tests/gdb.rs` debugs, `ledger32.elf` the same for
RV32, and `calls.elf` has functions for GDB to call. `build.sh` makes each from its C file and `start.S`,
for the board `basic`, with debug information and without optimization. They
also run on QEMU's `virt`, whose GDB server is the independent reference for
these tests.

```sh
# with riscv64-linux-gnu-gdb, gdb-multiarch, gdb, or what LEMU_GDB names
cargo test -p lemu-cli --test gdb -- --ignored
# the same questions to qemu-system-riscv64 and qemu-system-riscv32
LEMU_GDB_SERVER=qemu cargo test -p lemu-cli --test gdb -- --ignored --nocapture
```

The `random_sessions` compare every stop at a breakpoint with a condition with that
of GDB alone, once for the ledger and once for xv6 with three harts. A failure names
its seed, `LEMU_SEED` begins with another one, and `LEMU_ROUNDS` sets how many run.

Some tests are skipped with QEMU and say why, because it behaves differently: it
starts in its own ROM instead of at the entry of the program, `ebreak` does not
end the program, the machine runs on when GDB leaves, a watchpoint is for
the addresses of one address space, and it does not go back by itself. GDB cannot
record what a kernel does or what a program reads, either.

QEMU does not go back here, so GDB records the program by itself (`record full`)
and goes back in that. This was compared with GDB 17.2. In GDB 18.1 the
recording has two mistakes of its own, which make two tests fail with QEMU: a
`reverse-stepi` at the start goes forward, and going on after a change in the
past ends in an internal error.
