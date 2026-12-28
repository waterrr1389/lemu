# xv6 for the tests of `lemu gdb`

`build.sh` fetches xv6-riscv of MIT, whose terms are in its `LICENSE`, and
builds it with debug information. Nothing of it is in this directory; the web
page has a kernel of the same version without debug information.

It needs git, make, perl, and a GCC for RISC-V. If xv6's Makefile picks a
toolchain that is not complete, `TOOLPREFIX` names another.

```sh
TOOLPREFIX=riscv64-linux-gnu- crates/lemu-cli/tests/xv6/build.sh /tmp/xv6
LEMU_XV6=/tmp/xv6 cargo test --release -p lemu-cli --test gdb -- --ignored
```

With `LEMU_GDB_SERVER=qemu` the same tests ask QEMU, as
[tests/gdb](../gdb/README.md) says. No other QEMU may use this tree while the
tests run: one that can write to `fs.img` keeps the others from opening it.
