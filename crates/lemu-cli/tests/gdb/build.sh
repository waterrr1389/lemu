#!/bin/sh
# Builds `ledger.elf`, which tests/gdb.rs debugs. Needs a GCC for RISC-V, whose
# prefix can be in CROSS_COMPILE. The names of the sources in it are relative to
# this directory, so that it is the same wherever it was built.
set -eu
cd "$(dirname "$0")"
"${CROSS_COMPILE:-riscv64-linux-gnu-}gcc" -g -O0 -Wall -march=rv64imac_zicsr -mabi=lp64 \
	-mcmodel=medany -mno-relax -msmall-data-limit=0 -ffreestanding -fno-pic \
	-fno-stack-protector -fno-asynchronous-unwind-tables \
	-ffile-prefix-map="$PWD=." \
	-nostdlib -static -Wl,--build-id=none -Wl,--no-warn-rwx-segments \
	-T link.ld -o ledger.elf start.S ledger.c
