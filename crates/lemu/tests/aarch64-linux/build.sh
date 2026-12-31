#!/bin/sh
# Builds what tests/aarch64_linux.rs runs: the kernel `Image`, its names in
# `vmlinux`, and a RAM disk with `init` as its only file.
# `build.sh KERNEL_SOURCE OUTPUT`, see README.md.
set -eu
here=$(cd "$(dirname "$0")" && pwd)
source=$(cd "$1" && pwd)
mkdir -p "$2"
out=$(cd "$2" && pwd)
cross=${CROSS_COMPILE:-aarch64-linux-gnu-}
kernel() {
	make -C "$source" O="$out/kernel" ARCH=arm64 CROSS_COMPILE="$cross" "$@"
}

mkdir -p "$out/kernel"
kernel allnoconfig
cat "$here/kernel.config" >>"$out/kernel/.config"
kernel olddefconfig
# An option that does not exist, or needs another one, is left out without a word.
while read -r line; do
	if ! grep -qxF -e "$line" "$out/kernel/.config"; then
		echo "build.sh: the kernel does not take ${line%%=*} from kernel.config" >&2
		exit 1
	fi
done <"$here/kernel.config"
kernel headers_install INSTALL_HDR_PATH="$out/headers"
"${cross}gcc" -Os -mgeneral-regs-only -static -nostdlib -ffreestanding -fno-stack-protector \
	-I"$out/headers/include" -include "$source/tools/include/nolibc/nolibc.h" \
	-o "$out/init" "$here/init.c"
(cd "$out" && echo init | cpio -o -H newc --quiet --reproducible -R 0:0 >initrd.cpio)

kernel -j"${JOBS:-4}" Image
cp "$out/kernel/arch/arm64/boot/Image" "$out/kernel/vmlinux" "$out"
