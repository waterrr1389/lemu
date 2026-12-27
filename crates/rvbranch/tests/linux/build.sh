#!/bin/sh
# Builds what tests/linux.rs runs: linux.elf, with firmware and kernel, and a
# disk. `build.sh KERNEL_SOURCE OUTPUT`, see README.md.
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
{
	cat "$here/kernel.config"
	echo "CONFIG_INITRAMFS_SOURCE=\"$out/files\""
} >>"$out/kernel/.config"
kernel olddefconfig
kernel headers_install INSTALL_HDR_PATH="$out/headers"

"${cross}gcc" -Os -march=rv64imac_zicsr -mabi=lp64 -static -nostdlib \
	-ffreestanding -fno-stack-protector -I"$out/headers/include" \
	-include "$source/tools/include/nolibc/nolibc.h" -o "$out/init" "$here/init.c"
cat >"$out/files" <<END
dir /dev 755 0 0
nod /dev/console 600 0 0 c 5 1
file /init $out/init 755 0 0
END
kernel -j"${JOBS:-4}" Image

cp "$firmware" "$out/firmware.bin"
cp "$out/kernel/arch/riscv/boot/Image" "$out/Image"
"${cross}gcc" -march=rv64imac_zicsr -mabi=lp64 -static -nostdlib -Wl,--build-id=none \
	-I"$out" -Wa,-I"$out" -T "$here/linux.ld" -o "$out/linux.elf" "$here/linux.S"

rm -rf "$out/tree" "$out/disk.img"
mkdir "$out/tree"
echo "hello from the disk" >"$out/tree/hello"
mkfs.ext4 -q -d "$out/tree" "$out/disk.img" 16M
