# LeMU in a browser

A page that runs programs for RISC-V and AArch64, goes back in their past, and
shares an instant as a link. Nothing is sent to a server; the link holds the program and
everything that was typed.

```sh
rustup target add wasm32-unknown-unknown      # once
web/build.sh
python3 -m http.server --directory web 8000   # or any other static server
```

Then open <http://localhost:8000>. Four programs are included; ELF files, flat
images, kernel images and saved executions can be opened or dropped on the page. An
ELF file and a second file together are a program and what its disk contains.

The included programs are for RISC-V. An ELF file for AArch64 runs on the board
`virt`, alone or with a disk, and everything below works with it as well; the
line beside the program names the instruction set and the board. A flat image
is a RISC-V program. A machine with several harts is not shown yet, of either
kind. Vector registers are shown as halves of 64 bits, such as `v0.lo` and `v0.hi`, in
hexadecimal, since nothing tells what is in them.

The `Image` of a Linux kernel for AArch64 runs on `virt`, too. Open it alone, or
together with a RAM disk (initrd), a disk, and ELF files that have names, such as
`vmlinux` and the programs of the RAM disk. A file beside a kernel is its RAM disk if it
begins as a `cpio` archive (`070701` or `070702`) or as what `gzip`, `xz`, `zstd` or
`lz4 -l` writes, and otherwise its disk. The kernel starts without a command line; type
one, such as `console=ttyAMA0`, and press *Start again*.
`crates/lemu/tests/aarch64-linux` says how to build a small Linux.

- **Small system with a bug** has three tasks, a timer and a shell. Type
  `rename 1 primefinder`: the kernel panics a little later. *Find the cause*
  goes to the instruction that failed. From there, *Follow it to* leads from the
  bad address to the pointer it was read from, and to the instruction that
  overwrote the pointer.
- **xv6** is the teaching Unix of MIT, with a shell and a disk. Try `ls`, or
  `echo hello > note` and `cat note`. The disk belongs to the machine: go back to
  before the file was written, and it is not there. Under *Disk*, enter `"hello"`
  to find the text there, and follow it back to where it came from.
- **Snake** draws on the screen and is played with the arrow keys. Pause it and
  click a pixel to find the instruction that drew it.
- **Sensor monitor** waits for numbers. Its source is in `studio/demo`.

Linux for RISC-V runs here too. It is not included; `crates/lemu/tests/linux` says how
to build one. Open `linux.elf` and `disk.img` together, with `kernel/vmlinux` and
`init` for the names, and press *Run*.

| Key | |
| --- | --- |
| space | run or pause |
| `←` `→` | one instruction back or forward |
| `Home` `End` | start and end of the execution |

Selecting a register or a word of memory, or going to an address, shows what
wrote it. In a run of billions of instructions that can take a while; the rest
of the page can be used meanwhile, and *Cancel* gives up.

Each line that was typed can be clicked, to go back to right before it. What is
typed or changed there starts another future; the one that was left is kept, and
*Go to the other future* switches between the two. Enter a function above the
instructions, such as `sys_open`, to go to its last run or to stop at its next.
*Calls* tells which calls led to the present instruction; each of them leads to
where it was made. That executes the whole past again.

The programs on a disk of xv6 are read from it, so their functions have names
where they run. For other systems, open the ELF files that have the names
together with the rest.

While the console or the screen has the focus, keys go to the program.

`node web/test.mjs` checks the page in a headless Chromium, with Linux too if
`LEMU_LINUX` names the folder in which it was built, or `LEMU_AARCH64_LINUX` that of
Linux for AArch64. Its programs for AArch64 are those in `crates/lemu/tests`:
`calls.elf`, `copy.elf` and the kernel image `image.bin` in `aarch64-programs`, and the
port of xv6 in `aarch64-xv6`. The programs' sources
and the Makefile that builds them are in `programs/`, except those of xv6:
`programs/xv6/build.sh` fetches and builds it.
