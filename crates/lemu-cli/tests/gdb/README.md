# Programs for the tests of `lemu gdb`

`ledger.elf` is what most of `tests/gdb.rs` debugs. It is made from `ledger.c`
and `start.S` by `build.sh`, for the board `basic`, with debug information and
without optimization. It also runs on QEMU's `virt`, whose GDB server is the
independent reference for these tests.

```sh
# with riscv64-linux-gnu-gdb, gdb-multiarch, gdb, or what LEMU_GDB names
cargo test -p lemu-cli --test gdb -- --ignored
# the same questions to qemu-system-riscv64 and qemu-system-riscv32
LEMU_GDB_SERVER=qemu cargo test -p lemu-cli --test gdb -- --ignored --nocapture
```

The tests that go back are skipped with QEMU, which cannot. So are four more,
because it behaves differently: it starts in its own ROM instead of at the entry
of the program, `ebreak` does not end the program, the machine runs on when GDB
leaves, and a watchpoint is for the addresses of one address space, not for
the place in memory.
