# Programs for the AArch64 machine

Bare-metal programs for the board `virt`, written for these tests. `build.sh`
makes each `NAME.elf` from its C file, `NAME.S` if there is one, `start.S` and
`board.h`, and `NAME.txt` is what QEMU prints for it:

```sh
qemu-system-aarch64 -M virt -cpu cortex-a57 -semihosting -no-reboot -display none \
    -serial stdio -monitor none -kernel NAME.elf >NAME.txt 2>&1 </dev/null
```

`image` is a kernel image, `image.bin`, with a header from `image.S` in front. It is
given a RAM disk and a command line:

```sh
printf 'a text from the RAM disk\nand its last line\n' >/tmp/image.initrd
qemu-system-aarch64 -M virt -cpu cortex-a57 -m 128M -no-reboot -display none \
    -serial stdio -monitor none -kernel image.bin -initrd /tmp/image.initrd \
    -append 'console=ttyAMA0 name="two words"' >image.txt 2>&1 </dev/null
```

`cores` needs `-smp 3` there. `echo` waits for what is typed, so there is no `echo.txt`.
What `race` prints depends on the order in which its two
cores go on, so there is no `race.txt`.

| Program | What it does |
| --- | --- |
| `serial` | sets up the PL011, reads its registers and prints |
| `echo` | prints what arrives in capitals, up to a full stop |
| `calls` | runs a process at EL0 that asks for everything by system calls, and counts wrong once |
| `exceptions` | causes exceptions at EL1 and EL0, and prints what the handler finds |
| `psci` | asks the firmware what it has, and to switch off |
| `reset` | asks it to start again |
| `spaces` | runs a process twice at the same addresses, each time with page tables and memory of its own |
| `interrupts` | is interrupted by both timers and by two shared peripheral interrupts, one of them during another interrupt, and sleeps in between |
| `cores` | starts two more cores and turns one off. All three count together with exclusive instructions and a lock, wait for each other by events, and interrupt each other |
| `race` | adds to one variable on two cores without a lock, and says so if some of it is lost |
| `copy` | allows vector registers, and copies 16 bytes twice by way of V0 |
| `image` | tells which registers, command line and RAM disk a boot loader passes to a kernel |
| `semihosting` | prints through the debugger, and ends with a code |
| `checksum` | fills and copies memory at several lengths and alignments, and prints a checksum of bytes after each |
| `doubles` | prints doubles as decimal numbers, with a fixed number of digits and with an exponent |
| `numeric` | multiplies matrices of doubles, takes square roots of singles, converts between singles and integers, and prints the results as decimal numbers and as bits |

The last three use vector registers: `build.sh` lets the compiler do so and turns loops into
vector code. They allow that in `CPACR_EL1` and turn on translation first, both with
`vectors.h`. Without translation RAM is Device memory, where an access that is not aligned is
a fault, and vector code makes such accesses.

`tests/aarch64_virt.rs` runs them here, and with `--ignored` in QEMU.
