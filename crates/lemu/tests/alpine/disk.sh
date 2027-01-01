#!/bin/sh
# Puts Alpine Linux for a machine without a network card on a disk, `disk.img`, with
# a login on its serial line. `disk.sh ARCH CHECKSUM TERMINAL OUTPUT`: what Alpine
# calls the architecture, the checksum of its mini root file system, and what Linux
# calls the serial line. The recipes here and in ../aarch64-alpine call it.
set -eu
here=$(cd "$(dirname "$0")" && pwd)
arch=$1
# The keys that everything else is checked with are in this file system, so the server
# must not be the one that vouches for it.
checksum=$2
terminal=$3
mkdir -p "$4"
out=$(cd "$4" && pwd)
version=3.25.1
# When the package manager was built that this was written with, 3.0.15-r0.
oldest=1798011868
branch=v${version%.*}
mirror=${MIRROR:-https://dl-cdn.alpinelinux.org/alpine}
packages="openrc busybox-openrc python3 sqlite"
# The owners of the files on the disk are not the one who runs this.
as_root() {
	unshare --map-auto --map-root-user "$@"
}

mkdir -p "$out/download"
cd "$out/download"
root=alpine-minirootfs-$version-$arch.tar.gz
if [ ! -e "$root" ]; then
	# A download that was cut off must not look like a whole one next time.
	curl -fsS -o "$root.part" "$mirror/$branch/releases/$arch/$root"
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
# It checks the signatures itself. Scripts of packages would need a host of that
# architecture.
mkdir -p cache
as_root ./apk.static --root "$out/root" --arch "$arch" --keys-dir etc/apk/keys \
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
sed -i -e '/^tty[1-6]:/d' -e '/^#ttyS0:/{s/^#//;s/ttyS0/$terminal/g}' inittab
sed -i 's/^root:[^:]*:/root::/' shadow
echo '/dev/vda / ext4 rw,relatime 0 1' >fstab
rm -f "$out/disk.img"
mkfs.ext4 -q -d "$out/root" "$out/disk.img" 128M
END
