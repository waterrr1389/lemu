# Alpine Linux for AArch64

`build.sh` puts [Alpine Linux](https://alpinelinux.org) 3.25 for aarch64 on a disk for
the boards `virt` and `virt-gicv3`, and builds a kernel for it:

| | |
| --- | --- |
| `Image` | the kernel of [`../aarch64-linux`](../aarch64-linux/README.md) with what `../alpine/kernel.config` adds |
| `vmlinux` | the same as an ELF file, for its names |
| `disk.img` | Alpine's mini root file system, with OpenRC, Python and SQLite |

Nothing in the kernel is changed for LeMU, and no command line is built into it.
Without `root=/dev/vda` in `--append` it finds no root file system and panics. There
is a terminal on the serial line, and `root` has no password. The machine has no
network card.

It needs what `../aarch64-linux` needs except for `cpio`, and besides what
[`../alpine`](../alpine/README.md) needs for the disk: `curl`, `openssl`, `python3`,
`mkfs.ext4` and `unshare` with ranges of user IDs. The README there says which source
of Linux to fetch, how to check it, and what of Alpine's server is trusted and what is
not. Both disks are made by `../alpine/disk.sh`.

```sh
# with 4 jobs, or as many as JOBS says
crates/lemu/tests/aarch64-alpine/build.sh ~/linux-6.12.123 /tmp/aarch64-alpine
# log in as root
lemu run /tmp/aarch64-alpine/Image --disk /tmp/aarch64-alpine/disk.img \
    --append 'console=ttyAMA0 root=/dev/vda rw'
# the same with a GICv3
lemu run /tmp/aarch64-alpine/Image --machine virt-gicv3 \
    --disk /tmp/aarch64-alpine/disk.img --append 'console=ttyAMA0 root=/dev/vda rw'
# as a test on both boards, with one and with four cores: boot, calculate, write,
# power off, check the disk, boot from it
LEMU_AARCH64_ALPINE=/tmp/aarch64-alpine \
    cargo test --release -p lemu-emulator --test aarch64_alpine -- --ignored --nocapture
```

What to expect, on a notebook processor of 2024 that has other work to do:

| | |
| --- | --- |
| Building the kernel, 4 jobs | 3 min 30 s |
| `Image` | 7.7 MB |
| `disk.img` | 128 MiB, of which 65 are used |
| To download, without the source of Linux | 24 MB |
| From power on to a shell, one core | 701 to 702 million steps, 7 s |
| The same with four cores | 721 to 722 million steps, 8 s |
| Starting Python and adding 20,000 square roots | 176 to 261 million steps, 2 s |
| The two tests, which run side by side | 2 min 30 s |

The 128 MiB of RAM that the boards have are enough; more than 100 of them are free
after the start. During the start OpenRC complains about clocks, since the machine has
none that knows the date, and about modules and settings that this kernel does without.
The first program that asks Linux for random numbers, which Python does, waits one or
two seconds of the machine's time for them, or 100 to 200 million steps.
