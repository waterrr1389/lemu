#!/bin/sh
# Builds what tests/aarch64_alpine.rs runs: the kernel `Image`, its names in
# `vmlinux`, and a disk with Alpine Linux. `build.sh KERNEL_SOURCE OUTPUT`, see
# README.md.
set -eu
here=$(cd "$(dirname "$0")" && pwd)
source=$(cd "$1" && pwd)
mkdir -p "$2"
out=$(cd "$2" && pwd)
cross=${CROSS_COMPILE:-aarch64-linux-gnu-}
kernel() {
	make -C "$source" O="$out/kernel" ARCH=arm64 CROSS_COMPILE="$cross" "$@"
}

# The command line in the second list is for RISC-V. Here the kernel is given one.
options=$(cat "$here/../aarch64-linux/kernel.config" "$here/../alpine/kernel.config" |
	sed -e '/^#/d' -e '/^CONFIG_CMDLINE=/d')
mkdir -p "$out/kernel"
kernel allnoconfig
echo "$options" >>"$out/kernel/.config"
kernel olddefconfig
# An option that does not exist, or needs another one, is left out without a word.
while read -r line; do
	if ! grep -qxF -e "$line" "$out/kernel/.config"; then
		echo "build.sh: the kernel does not take ${line%%=*}" >&2
		exit 1
	fi
done <<END
$options
END
kernel -j"${JOBS:-4}" Image
cp "$out/kernel/arch/arm64/boot/Image" "$out/kernel/vmlinux" "$out"

"$here/../alpine/disk.sh" aarch64 \
	ec3045bc27d4fdb0a6f4405f7f8a71058477832225c03f853f062e949d442964 ttyAMA0 "$out"
ls -l "$out/Image" "$out/disk.img"
