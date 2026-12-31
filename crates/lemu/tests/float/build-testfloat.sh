#!/bin/sh
# Builds the TestFloat that the tests compare with: build-testfloat.sh DIRECTORY
#
# DIRECTORY gets testfloat_gen-RISCV, whose results are those of SoftFloat with
# the rules of RISC-V. Name it in TESTFLOAT_GEN with its absolute path. Needs GCC
# and Make.
set -eu
softfloat=5c06db33fc1e2130f67c045327b0ec949032df1d
softfloat_sha256=15ad5841e88fe09422a8e31a0ef3fe126ecf678f52c9a3882f3373d47752aebe
testfloat=06b20075dd3c1a5d0dd007a93643282832221612
testfloat_sha256=38ea6ca7727ba5f22f53cf35128bb74cc5fde9ffbb02d87b01a7499e9e25f122

mkdir -p "$1"
out=$(cd "$1" && pwd)
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
cd "$work"
# fetch NAME COMMIT SHA256
fetch() {
  curl -sSfL -o "$1.tar.gz" "https://github.com/ucb-bar/$1/archive/$2.tar.gz"
  echo "$3  $1.tar.gz" | sha256sum -c -
  tar xf "$1.tar.gz"
}
fetch berkeley-softfloat-3 "$softfloat" "$softfloat_sha256"
fetch berkeley-testfloat-3 "$testfloat" "$testfloat_sha256"

softfloat_dir=$work/berkeley-softfloat-3-$softfloat
platform=build/Linux-x86_64-GCC
make -C "$softfloat_dir/$platform" -j"${JOBS:-$(nproc)}" SPECIALIZE_TYPE=RISCV
make -C "berkeley-testfloat-3-$testfloat/$platform" -j"${JOBS:-$(nproc)}" \
  SOFTFLOAT_DIR="$softfloat_dir" testfloat_gen
strip -o "$out/testfloat_gen-RISCV" "berkeley-testfloat-3-$testfloat/$platform/testfloat_gen"
