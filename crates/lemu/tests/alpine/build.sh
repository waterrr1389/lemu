#!/bin/sh
# Builds what tests/alpine.rs runs: linux.elf, with firmware and kernel, and a
# disk with Alpine Linux. `build.sh KERNEL_SOURCE OUTPUT`, see README.md.
set -eu
here=$(cd "$(dirname "$0")" && pwd)
source=$(cd "$1" && pwd)
mkdir -p "$2"
out=$(cd "$2" && pwd)
firmware=${FIRMWARE:-/usr/share/qemu/opensbi-riscv64-generic-fw_dynamic.bin}
cross=${CROSS_COMPILE:-riscv64-linux-gnu-}
kernel() {
	make -C "$source" O="$out/kernel" ARCH=riscv CROSS_COMPILE="$cross" "$@"
}

mkdir -p "$out/kernel"
kernel allnoconfig
cat "$here/../linux/kernel.config" "$here/kernel.config" >>"$out/kernel/.config"
echo CONFIG_ARCH_RV64I=y >>"$out/kernel/.config"
kernel olddefconfig
kernel -j"${JOBS:-4}" Image
cp "$firmware" "$out/firmware.bin"
cp "$out/kernel/arch/riscv/boot/Image" "$out/Image"
"${cross}gcc" -march=rv64imac_zicsr -mabi=lp64 -Wl,-m,elf64lriscv -static -nostdlib \
	-Wl,--build-id=none -I"$out" -Wa,-I"$out" -T "$here/../linux/linux.ld" \
	-o "$out/linux.elf" "$here/../linux/linux.S"

"$here/disk.sh" riscv64 a063c755016f21902d3fee36674737e9dffd2008b610eeefe59221512c93cd72 \
	ttyS0 "$out"
ls -l "$out/linux.elf" "$out/disk.img"
