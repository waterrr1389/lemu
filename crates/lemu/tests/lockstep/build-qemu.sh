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
./configure --target-list=riscv32-softmmu,riscv64-softmmu \
  --without-default-features --enable-tcg --enable-fdt=internal
make -j"${JOBS:-$(nproc)}" qemu-system-riscv32 qemu-system-riscv64
strip -o "$out/qemu-system-riscv32" build/qemu-system-riscv32
strip -o "$out/qemu-system-riscv64" build/qemu-system-riscv64
