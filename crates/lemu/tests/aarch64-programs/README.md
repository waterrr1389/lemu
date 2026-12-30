# Programs for the AArch64 machine

Bare-metal programs for the board `virt`, written for these tests. `build.sh`
makes each `NAME.elf` from its C file, `start.S` and `board.h`, and `NAME.txt` is
what QEMU prints for it:

```sh
qemu-system-aarch64 -M virt -cpu cortex-a57 -semihosting -no-reboot -display none \
    -serial stdio -monitor none -kernel NAME.elf >NAME.txt 2>&1 </dev/null
```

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
| `semihosting` | prints through the debugger, and ends with a code |

`tests/aarch64_virt.rs` runs them here, and with `--ignored` in QEMU.
