# Alpine Linux

`build.sh` puts [Alpine Linux](https://alpinelinux.org) 3.25 for riscv64 on a
disk for the board `virt`: its mini root file system, and with Alpine's package
manager OpenRC, Python and SQLite. The kernel is that of
[`../linux`](../linux/README.md) with what `kernel.config` adds. There is a
terminal on the serial line, and `root` has no password. The machine has no
network card.

It needs what `../linux` needs, all for 64 bits, and besides `curl`, `openssl`,
`python3` and `unshare` with ranges of user IDs (`/etc/subuid`), so that the files
belong to the right users without root's rights. Linux comes from
<https://kernel.org>, which also has `sha256sums.asc` to check it with. The script
fetches the rest from Alpine's server or another `MIRROR`. It checks the root file
system against its published checksum, and the package manager and all packages
against Alpine's signatures. Nothing of these is in this repository: they have
licences of their own.

```sh
crates/rvbranch/tests/alpine/build.sh ~/linux-6.12.123 /tmp/alpine
# log in as root
rvbranch run /tmp/alpine/linux.elf --disk /tmp/alpine/disk.img
# as a test: boot, calculate, write, power off, check the disk, boot from it
RVBRANCH_ALPINE=/tmp/alpine cargo test --release -p rvbranch --test alpine -- --ignored
```

What to expect, on a notebook processor of 2024 that has other work to do:

| | |
| --- | --- |
| Building the kernel and the disk, 6 jobs | 1 min 45 s |
| `linux.elf`, firmware and kernel | 5.4 MB |
| `disk.img` | 128 MiB, of which 55 are used |
| To download, without the source of Linux | 24 MB |
| From power on to the login | 820 million steps, 11 to 13 s |
| Starting Python and adding 20,000 square roots | 275 million steps, 4 s |

The 128 MiB of RAM that the board has are enough; 108 of them are free after the
start. During the start OpenRC complains about clocks, since the machine has none
that knows the date, and about modules and settings that this kernel does without.
