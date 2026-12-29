#!/bin/sh
# Builds the programs that tests/gdb.rs debugs. Needs a GCC for RISC-V, whose
# prefix can be in CROSS_COMPILE. The names of the sources in them are relative
# to this directory, so that they are the same wherever they were built.
set -eu
cd "$(dirname "$0")"

# build NAME ARCHITECTURE ABI [OPTION...]
# A 32 at the end of the name does not belong to that of the source.
build() {
	name=$1 march=$2 mabi=$3
	shift 3
	"${CROSS_COMPILE:-riscv64-linux-gnu-}gcc" -g -O0 -Wall -march="$march" -mabi="$mabi" \
		-mcmodel=medany -mno-relax -msmall-data-limit=0 -ffreestanding -fno-pic \
		-fno-stack-protector -fno-asynchronous-unwind-tables \
		-ffile-prefix-map="$PWD=." \
		-nostdlib -static -Wl,--build-id=none -Wl,--no-warn-rwx-segments \
		"$@" -T link.ld -o "$name.elf" start.S "${name%32}.c"
}

# The linker script drops `.eh_frame`. This puts what it says into `.debug_frame`,
# without which GDB cannot translate a condition with a local on the stack. `calls`
# stays a program that has neither.
build ledger rv64imac_zicsr lp64 -fno-unwind-tables
build ledger32 rv32imac_zicsr ilp32 -fno-unwind-tables
build calls rv64gc lp64d
