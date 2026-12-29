# Linux

`build.sh` makes a small Linux for the board `virt`: a kernel that is configured
by `kernel.config`, with the shell in `init.c` as its first process, behind the
OpenSBI that comes with QEMU. The shell's command
`compute` runs processes that calculate at the same time and check that nobody
else changed their floating point registers. The kernel uses up to 8 harts, as
many as `--harts` gives the machine.

It needs the source of Linux 6.12 from <https://kernel.org>, a GCC for
`riscv64-linux-gnu`, `mkfs.ext4`, and `opensbi-riscv64-generic-fw_dynamic.bin`,
which `FIRMWARE` can name if it is not in `/usr/share/qemu`. Nothing of these is
in this repository. With `XLEN=32` in its environment the script builds for RV32.

```sh
crates/lemu/tests/linux/build.sh ~/linux-6.12 /tmp/linux
# a prompt with ls, cat, mount, write, fork, compute and poweroff
lemu run /tmp/linux/linux.elf --disk /tmp/linux/disk.img
# the same as a test
LEMU_LINUX=/tmp/linux cargo test --release -p lemu-emulator --test linux -- --ignored
```
