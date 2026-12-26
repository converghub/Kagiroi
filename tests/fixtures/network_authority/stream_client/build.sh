#!/bin/sh
# Build a static test-only Linux/AArch64 image. There is no interpreter or input code.
set -eu
here=$(CDPATH= cd -- "$(dirname -- "$0")" && pwd)
out=${1:?pass the output file}
case ${2:-receive} in
    receive) source=client.c ;;
    upload) source=upload.c ;;
    *) exit 2 ;;
esac
clang=${CLANG:-clang}
lld=${LD_LLD:-ld.lld}
objcopy=${LLVM_OBJCOPY:-llvm-objcopy}
tmp=$(mktemp -d)
trap 'rm -f "$tmp/linked"; rmdir "$tmp"' EXIT
"$clang" --target=aarch64-linux-gnu -Oz -fomit-frame-pointer -ffreestanding \
    -fno-stack-protector -fno-builtin -fno-unwind-tables -nostdlib -static \
    -fuse-ld="$lld" -Wl,-T,"$here/client.ld",--build-id=none,-z,max-page-size=4096,--strip-all \
    "$here/$source" -o "$tmp/linked"
"$objcopy" --strip-sections "$tmp/linked" "$out"
