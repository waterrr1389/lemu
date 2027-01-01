#!/bin/sh
# Builds the programs, each from its C file, its NAME.S if it has one, and the two that
# all have in common, and `image` as a kernel image, whose header is in image.S. Needs
# clang, lld and llvm-objcopy. The names of the sources in them are relative to this
# directory, so that they are the same wherever they were built.
set -eu
cd "$(dirname "$0")"

for name in serial echo calls exceptions psci semihosting reset spaces interrupts cores race copy image; do
	script=link.ld
	[ ! -f "$name.ld" ] || script=$name.ld
	head=
	[ ! -f "$name.S" ] || head=$name.S
	clang --target=aarch64-none-elf -mgeneral-regs-only -march=armv8-a \
		-g -O1 -Wall -Wextra -ffreestanding -fno-pic -fno-stack-protector \
		-fno-asynchronous-unwind-tables -ffile-prefix-map="$PWD=." \
		-nostdlib -static -fuse-ld=lld -Wl,--build-id=none -Wl,-z,max-page-size=4096 -T "$script" \
		-o "$name.elf" start.S $head "$name.c"
done
# With vector registers, and optimized so that loops become vector code.
for name in checksum doubles numeric; do
	clang --target=aarch64-none-elf -march=armv8-a \
		-g -O2 -fno-math-errno -Wall -Wextra -ffreestanding -fno-pic -fno-stack-protector \
		-fno-asynchronous-unwind-tables -ffile-prefix-map="$PWD=." \
		-nostdlib -static -fuse-ld=lld -Wl,--build-id=none -Wl,-z,max-page-size=4096 -T link.ld \
		-o "$name.elf" start.S "$name.c"
done
llvm-objcopy -O binary image.elf image.bin
rm image.elf
