#!/bin/sh
# Builds the test programs from a checkout of riscv-tests and its submodule env:
#
#   build.sh path/to/riscv-tests output-directory
#
# Each program becomes a flat image for address 0x80000000. Those with "-p-" in
# their name run on physical addresses, those with "-v-" in user mode under
# virtual memory. The file "index" lists them with the address of the word where
# they report their result: 1 for success, else twice the failed case plus 1.
set -eu
source=$(realpath "$1")
output=$2
prefix=${RISCV_PREFIX:-riscv64-linux-gnu-}
mkdir -p "$output"
work=$(mktemp -d)
object=$work/program
rm -f "$output/index"
trap 'rm -rf "$work"' EXIT
# The headers of a hosted glibc ask for these, but not for anything in them.
mkdir "$work/gnu"
touch "$work/gnu/stubs-ilp32.h" "$work/gnu/stubs-lp64.h"

build() { # name, march, mabi, environment, files...
    name=$1 march=$2 mabi=$3 env=$source/env/$4
    shift 4
    # The assembler also knows floating point, which the kernel of the virtual
    # environment mentions. The compiler must not use it.
    "${prefix}gcc" -march="$march" -mabi="$mabi" -static -mcmodel=medany \
        -fvisibility=hidden -nostdlib -nostartfiles -ffreestanding -O2 -std=gnu99 \
        -fno-stack-protector -fno-pie -no-pie -Wl,--build-id=none,--no-warn-rwx-segments \
        -mno-riscv-attribute -Wa,-march="${march%_f_d}_f_d" -DENTROPY=0x1234567 -I"$work" -I"$env" -I"$source/isa/macros/scalar" -T"$env/link.ld" \
        "$@" -o "$object"
    tohost=$("${prefix}nm" "$object" | sed -n 's/^0*\([0-9a-f]*\) . tohost$/\1/p')
    echo "$name $tohost" >>"$output/index"
    "${prefix}objcopy" -O binary "$object" "$output/$name.bin"
}

for xlen in 32 64; do
    [ $xlen = 32 ] && mabi=ilp32 || mabi=lp64
    for group in ui um ua uf ud uc mi si; do
        for test in "$source/isa/rv$xlen$group"/*.S; do
            case=$(basename "$test" .S)
            # Its Makefile leaves this one out: it needs 64-bit registers.
            [ "rv$xlen$group-$case" = rv32ud-move ] && continue
            march=rv${xlen}ima_zicsr_zifencei
            # These ask whether the hart is the one they were compiled for.
            [ $group = mi ] && march=${march}_f_d
            build "rv$xlen$group-p-$case" $march $mabi p "$test"
            case $group in
            u?) build "rv$xlen$group-v-$case" $march $mabi v \
                "$source"/env/v/entry.S "$source"/env/v/*.c "$test" ;;
            esac
        done
    done
done
