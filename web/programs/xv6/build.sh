#!/bin/sh
# Builds `kernel` and `fs.img` from xv6-riscv of MIT, whose terms are in LICENSE.
# There is one change: the kernel uses 16 MiB of RAM instead of 128, because it
# fills all of it at the start, which takes seconds in a browser.
# Needs git, make, perl, and a RISC-V compiler that xv6's Makefile finds, or
# whose prefix is in TOOLPREFIX.
set -eu
here=$(cd "$(dirname "$0")" && pwd)
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
git -C "$work" init -q
git -C "$work" fetch -q --depth 1 https://github.com/mit-pdos/xv6-riscv \
  fa2ddcb7ca87a77af579380a6eafd5aff163b44f
git -C "$work" checkout -q FETCH_HEAD
sed -i 's/(KERNBASE + 128 \* 1024 \* 1024)/(KERNBASE + 16 * 1024 * 1024)/' \
  "$work/kernel/memlayout.h"
grep -q 'KERNBASE + 16 \* 1024' "$work/kernel/memlayout.h"
make -C "$work" ${TOOLPREFIX:+TOOLPREFIX="$TOOLPREFIX"} kernel/kernel fs.img
"${TOOLPREFIX:-riscv64-unknown-elf-}objcopy" --strip-debug "$work/kernel/kernel" "$here/kernel"
cp "$work/fs.img" "$here/fs.img"
