# Alpine Linux

`build.sh` puts [Alpine Linux](https://alpinelinux.org) 3.25 for riscv64 on a
disk for the board `virt`: its mini root file system, and with Alpine's package
manager OpenRC, Python and SQLite. The kernel is that of
[`../linux`](../linux/README.md) with what `kernel.config` adds. There is a
terminal on the serial line, and `root` has no password. The machine has no
network card.

It needs what `../linux` needs, all for 64 bits, and besides `curl`, `openssl`,
`python3` and `unshare` with ranges of user IDs (`/etc/subuid`), so that the files
belong to the right users without root's rights. `disk.sh`, which makes the disk for
[AArch64](../aarch64-alpine/README.md) too, fetches the root file system and the
packages from Alpine's server or another `MIRROR`. It does not trust the server: the
checksum of the root file system is in `build.sh`, the keys are in that file system,
and the package manager, which runs on this computer, must be signed with them and no
older than the one that the script was written with. The package manager checks the
other packages itself. `test_verify.py` tries this with forged packages. A server can
still offer packages for the disk that are signed but not the newest.

Building Linux runs programs from its source, and the script takes the source as it
is. Check what you fetch from <https://kernel.org>, for the version used here with

```sh
echo "392e4f76ff9c70efabf4dc6d35ed340934b8b8c58e1c02fe8e19c53d842d37d5  linux-6.12.123.tar.xz" |
    sha256sum -c
```

Nothing of these is in this repository: they have licences of their own.

```sh
crates/lemu/tests/alpine/build.sh ~/linux-6.12.123 /tmp/alpine
# log in as root
lemu run /tmp/alpine/linux.elf --disk /tmp/alpine/disk.img
# as a test: boot, calculate, write, power off, check the disk, boot from it
LEMU_ALPINE=/tmp/alpine cargo test --release -p lemu-emulator --test alpine -- --ignored
```

What to expect, on a notebook processor of 2024 that has other work to do:

| | |
| --- | --- |
| Building the kernel and the disk, 6 jobs | 1 min 45 s |
| `linux.elf`, firmware and kernel | 5.4 MB |
| `disk.img` | 128 MiB, of which 55 are used |
| To download, without the source of Linux | 24 MB |
| From power on to the login | 880 million steps, 11 to 13 s |
| Starting Python and adding 20,000 square roots | 275 million steps, 4 s |

The 128 MiB of RAM that the board has are enough; 108 of them are free after the
start. During the start OpenRC complains about clocks, since the machine has none
that knows the date, and about modules and settings that this kernel does without.
