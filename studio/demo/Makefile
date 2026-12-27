# Rebuilds the committed monitor.elf. Needs clang with RISC-V support and lld.
CC     = clang
CFLAGS = --target=riscv32-unknown-elf -march=rv32im -mabi=ilp32 -O1 \
         -ffreestanding -fno-builtin -fno-pic -msmall-data-limit=0 \
         -fdata-sections -mllvm -enable-global-merge=false -Wall -Wextra \
         -nostdlib -static -fuse-ld=lld -Wl,-T,link.ld -Wl,--build-id=none

monitor.elf: start.S monitor.c link.ld Makefile
	$(CC) $(CFLAGS) start.S monitor.c -o $@
