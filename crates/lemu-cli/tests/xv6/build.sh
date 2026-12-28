#!/bin/sh
# Builds what the tests of `lemu gdb` with xv6 need: `build.sh OUTPUT`. The
# output is the tree of xv6-riscv of MIT with its sources, where GDB finds them,
# and with kernel/kernel, fs.img and user/_*, all with debug information.
# The version and the one change to it are those of web/programs/xv6/build.sh:
# 16 MiB of RAM instead of 128, which the kernel fills at the start.
# Needs git, make, perl, and a RISC-V compiler that xv6's Makefile finds, or
# whose prefix is in TOOLPREFIX.
set -eu
mkdir -p "$1"
out=$(cd "$1" && pwd)
if [ -n "$(ls -A "$out")" ]; then
	echo "$out is not empty" >&2
	exit 1
fi
git -C "$out" init -q
git -C "$out" fetch -q --depth 1 https://github.com/mit-pdos/xv6-riscv \
	fa2ddcb7ca87a77af579380a6eafd5aff163b44f
git -C "$out" checkout -q FETCH_HEAD
sed -i 's/(KERNBASE + 128 \* 1024 \* 1024)/(KERNBASE + 16 * 1024 * 1024)/' \
	"$out/kernel/memlayout.h"
grep -q 'KERNBASE + 16 \* 1024' "$out/kernel/memlayout.h"
make -C "$out" ${TOOLPREFIX:+TOOLPREFIX="$TOOLPREFIX"} kernel/kernel fs.img
