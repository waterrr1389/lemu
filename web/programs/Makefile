# Rebuilds the committed programs. Needs clang with RISC-V support and lld.
CC     = clang
CFLAGS = --target=riscv32-unknown-elf -march=rv32im_zicsr -mabi=ilp32 -O1 \
         -ffreestanding -fno-builtin -fno-pic -msmall-data-limit=0 \
         -Wall -Wextra -nostdlib -static -fuse-ld=lld -Wl,-T,link.ld \
         -Wl,--build-id=none -Wl,--strip-debug

all: system-nemu.elf snake-nemu.elf

%.elf: %.c start.S machine.h link.ld Makefile
	$(CC) $(CFLAGS) start.S $< -o $@
