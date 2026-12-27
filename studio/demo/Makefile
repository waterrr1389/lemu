# Rebuilds the committed programs. Needs clang with RISC-V support and lld.
CC     = clang
ARCH   = rv32im_zicsr
CFLAGS = --target=riscv32-unknown-elf -march=$(ARCH) -mabi=ilp32 -O1 \
         -ffreestanding -fno-builtin -fno-pic -msmall-data-limit=0 \
         -fdata-sections -mllvm -enable-global-merge=false -Wall -Wextra \
         -nostdlib -static -fuse-ld=lld -Wl,--build-id=none

all: monitor.elf calculator.elf breakout.elf race.elf

monitor.elf: ARCH = rv32im
monitor.elf: start.S monitor.c link.ld Makefile
	$(CC) $(CFLAGS) -Wl,-T,link.ld start.S monitor.c -o $@

calculator.elf breakout.elf: %.elf: start.S %.c console.h plain.ld Makefile
	$(CC) $(CFLAGS) -Wl,-T,plain.ld start.S $*.c -o $@

race.elf: start.S switch.S race.c plain.ld Makefile
	$(CC) $(CFLAGS) -Wl,-T,plain.ld start.S switch.S race.c -o $@

.PHONY: all
