#!/bin/sh
# Builds the QEMU that the tests compare with: build-qemu.sh DIRECTORY
#
# Distributions may have an older one, and what it does differs. QEMU 10.2, for
# example, reports a misaligned atomic instruction as a load. Needs a C compiler,
# Python, Ninja and GLib. Put DIRECTORY into PATH afterwards.
set -eu
version=11.1.4
sha256=2ec793f6eb71425797906837e05f7539df2ba580810d5bcfcbb06f2dc9b07458

mkdir -p "$1"
out=$(cd "$1" && pwd)
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
cd "$work"
curl -sSfLO "https://download.qemu.org/qemu-$version.tar.xz"
echo "$sha256  qemu-$version.tar.xz" | sha256sum -c -
tar xf "qemu-$version.tar.xz"
cd "qemu-$version"
./configure --target-list=riscv32-softmmu,riscv64-softmmu,aarch64-softmmu \
  --without-default-features --enable-tcg --enable-fdt=internal
programs="qemu-system-riscv32 qemu-system-riscv64 qemu-system-aarch64"
make -j"${JOBS:-$(nproc)}" $programs
for program in $programs; do
  strip -o "$out/$program" "build/$program"
done
