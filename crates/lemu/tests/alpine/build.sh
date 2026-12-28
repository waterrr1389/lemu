#!/bin/sh
# Builds what tests/alpine.rs runs: linux.elf, with firmware and kernel, and a
# disk with Alpine Linux. `build.sh KERNEL_SOURCE OUTPUT`, see README.md.
set -eu
here=$(cd "$(dirname "$0")" && pwd)
source=$(cd "$1" && pwd)
mkdir -p "$2"
out=$(cd "$2" && pwd)
version=3.25.1
# Of the mini root file system. The keys that everything else is checked with are
# in it, so the server must not be the one that vouches for it.
checksum=a063c755016f21902d3fee36674737e9dffd2008b610eeefe59221512c93cd72
# When the package manager was built that this was written with, 3.0.15-r0.
oldest=1798011868
branch=v${version%.*}
mirror=${MIRROR:-https://dl-cdn.alpinelinux.org/alpine}
packages="openrc busybox-openrc python3 sqlite"
firmware=${FIRMWARE:-/usr/share/qemu/opensbi-riscv64-generic-fw_dynamic.bin}
cross=${CROSS_COMPILE:-riscv64-linux-gnu-}
kernel() {
	make -C "$source" O="$out/kernel" ARCH=riscv CROSS_COMPILE="$cross" "$@"
}
# The owners of the files on the disk are not the one who runs this.
as_root() {
	unshare --map-auto --map-root-user "$@"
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

mkdir -p "$out/download"
cd "$out/download"
root=alpine-minirootfs-$version-riscv64.tar.gz
if [ ! -e "$root" ]; then
	# A download that was cut off must not look like a whole one next time.
	curl -fsS -o "$root.part" "$mirror/$branch/releases/riscv64/$root"
	mv "$root.part" "$root"
fi
echo "$checksum  $root" | sha256sum -c
[ ! -e "$out/root" ] || as_root rm -rf "$out/root"
mkdir "$out/root"
as_root tar xzf "$root" -C "$out/root"

# Alpine's package manager for this host, signed with a key that came along.
host=$(uname -m)
tool=$(curl -fsS "$mirror/$branch/main/$host/" |
	sed -n 's/.*href="\(apk-tools-static-[0-9a-z._-]*\.apk\)".*/\1/p' | tail -n 1)
curl -fsS -o apk-tools-static.apk \
	"$mirror/$branch/main/$host/${tool:?is not there for $host}"
python3 -I "$here/verify.py" apk-tools-static.apk "$out/root/usr/share/apk/keys/$host" \
	"$oldest" apk.static
# It checks the signatures itself. Scripts of packages would need a RISC-V host.
mkdir -p cache
as_root ./apk.static --root "$out/root" --arch riscv64 --keys-dir etc/apk/keys \
	--repositories-file /dev/null --repository "$mirror/$branch/main" \
	--cache-dir "$out/download/cache" --no-scripts --no-progress add $packages

# What setup-alpine would ask or do: services, a terminal on the serial line,
# and root without a password.
as_root sh -eu <<END
cd "$out/root/etc"
enable() {
	level=\$1
	shift
	for service; do
		ln -s "/etc/init.d/\$service" "runlevels/\$level/\$service"
	done
}
enable sysinit swclock devfs dmesg procfs sysfs
enable boot bootmisc hostname sysctl syslog
enable shutdown killprocs mount-ro savecache
sed -i -e '/^tty[1-6]:/d' -e 's/^#ttyS0:/ttyS0:/' inittab
sed -i 's/^root:[^:]*:/root::/' shadow
echo '/dev/vda / ext4 rw,relatime 0 1' >fstab
rm -f "$out/disk.img"
mkfs.ext4 -q -d "$out/root" "$out/disk.img" 128M
END
ls -l "$out/linux.elf" "$out/disk.img"
