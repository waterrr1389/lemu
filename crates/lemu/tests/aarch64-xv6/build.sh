#!/bin/sh
# Builds `kernel` and `fs.img` from the port of xv6 to AArch64, whose terms are in
# LICENSE.
# There are two changes:
# - The kernel uses 16 MiB of RAM instead of 128, because it fills all of it at the
#   start.
# - It enables the receive timeout interrupt of the PL011. With the FIFO, the
#   receive interrupt comes only at the level in UARTIFLS, which is 8 characters
#   (DDI 0183, 3.3.9), so a shorter line would stay unnoticed. In QEMU it comes at
#   the first character.
# Needs git, make, perl, a compiler for this computer, and one for AArch64, whose
# prefix is in TOOLPREFIX.
set -eu
here=$(cd "$(dirname "$0")" && pwd)
prefix=${TOOLPREFIX:-aarch64-linux-gnu-}
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
git -C "$work" init -q
git -C "$work" fetch -q --depth 1 https://github.com/nobody62/xv6-arm64 \
  3727fd3957dd6623b02efd300111660cb48bec0c
git -C "$work" checkout -q FETCH_HEAD
sed -i 's/KERNBASE + 128\*1024\*1024/KERNBASE + 16*1024*1024/' "$work/kernel/memlayout.h"
sed -i 's/(UART_IMSC, (1 << 4) | (1 << 5))/(UART_IMSC, (1 << 4) | (1 << 5) | (1 << 6))/' \
  "$work/kernel/uart.c"
test "$(git -C "$work" diff --numstat | tr '\t\n' '  ')" = "2 2 kernel/memlayout.h 1 1 kernel/uart.c "
make -C "$work" TOOLPREFIX="$prefix" kernel/kernel fs.img
"${prefix}objcopy" --strip-debug "$work/kernel/kernel" "$here/kernel"
cp "$work/fs.img" "$here/fs.img"
cp "$work/LICENSE" "$here/LICENSE"
