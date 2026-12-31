# Linux for AArch64

`build.sh` makes a small Linux for the boards `virt` and `virt-gicv3`, as a boot loader
would find it:

| | |
| --- | --- |
| `Image` | the kernel, configured by `kernel.config`, with its header in front |
| `initrd.cpio` | a RAM disk with one file, `/init`, the first process |
| `init` | that file, from `init.c`: it writes a line and switches the machine off, without any floating point |
| `vmlinux` | the kernel as an ELF file, for its names |

No command line and no RAM disk are built into the kernel, and nothing in it is
changed for LeMU. It uses up to 8 cores.

It needs the source of Linux 6.12.123 from <https://kernel.org>, a GCC for
`aarch64-linux-gnu`, which `CROSS_COMPILE` can name otherwise, `cpio`, and what Linux
needs to be built: `make`, a GCC for this computer, `flex`, `bison` and `bc`. Nothing
of these is in this repository. Building Linux runs programs from its source, and the
script takes the source as it is, so check what you fetch:

```sh
echo "392e4f76ff9c70efabf4dc6d35ed340934b8b8c58e1c02fe8e19c53d842d37d5  linux-6.12.123.tar.xz" |
    sha256sum -c
```

```sh
# with 4 jobs, or as many as JOBS says
crates/lemu/tests/aarch64-linux/build.sh ~/linux-6.12.123 /tmp/aarch64-linux
lemu run /tmp/aarch64-linux/Image --initrd /tmp/aarch64-linux/initrd.cpio \
    --append console=ttyAMA0
# the same with a GICv3, of which the kernel finds the redistributors
lemu run /tmp/aarch64-linux/Image --machine virt-gicv3 \
    --initrd /tmp/aarch64-linux/initrd.cpio --append console=ttyAMA0
# as a test on both boards, with one and with four cores, here and in QEMU
LEMU_AARCH64_LINUX=/tmp/aarch64-linux \
    cargo test --release -p lemu-emulator --test aarch64_linux -- --ignored --nocapture
```

Building takes about 3 minutes with 4 jobs, and a boot 16 to 18 million steps, less than
a second. The kernel tells how many breakpoints and watchpoints it found, and writes
their registers. It does so only with `CONFIG_PERF_EVENTS`, which is there for that.

A kernel that fails before its console works prints nothing. With
`earlycon=pl011,0x9000000` in the command line it shows its first messages, and
`lemu debug Image --symbols vmlinux` names the function where it stopped.
