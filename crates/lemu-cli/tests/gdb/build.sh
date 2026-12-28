#!/bin/sh
# Builds the programs that tests/gdb.rs debugs. Needs a GCC for RISC-V, whose
# prefix can be in CROSS_COMPILE. The names of the sources in them are relative
# to this directory, so that they are the same wherever they were built.
set -eu
cd "$(dirname "$0")"

# build NAME ARCHITECTURE ABI
build() {
	"${CROSS_COMPILE:-riscv64-linux-gnu-}gcc" -g -O0 -Wall -march="$2" -mabi="$3" \
		-mcmodel=medany -mno-relax -msmall-data-limit=0 -ffreestanding -fno-pic \
		-fno-stack-protector -fno-asynchronous-unwind-tables \
		-ffile-prefix-map="$PWD=." \
		-nostdlib -static -Wl,--build-id=none -Wl,--no-warn-rwx-segments \
		-T link.ld -o "$1.elf" start.S "$1.c"
}

build ledger rv64imac_zicsr lp64
build calls rv64gc lp64d
