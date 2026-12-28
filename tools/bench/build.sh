#!/bin/sh
# Builds the benchmark ROMs into .test-data/bench with clang and lld.
set -eu
HERE=$(cd "$(dirname "$0")" && pwd)
OUT=${1:-"$HERE/../../.test-data/bench"}
CLANG=${CLANG:-clang}
LLD=${LLD:-ld.lld}
mkdir -p "$OUT"
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
FLAGS="--target=armv4t-none-eabi -mcpu=arm7tdmi -mthumb -O2 -ffreestanding -fno-builtin -nostdlib -fno-exceptions -fno-unwind-tables -Wall"
$CLANG --target=armv4t-none-eabi -mcpu=arm7tdmi -c "$HERE/crt0.s" -o "$work/crt0.o"
$CLANG $FLAGS -c "$HERE/src/gba.c" -o "$work/gba.o"
for src in "$HERE"/src/*.c; do
  name=$(basename "$src" .c)
  [ "$name" = gba ] && continue
  $CLANG $FLAGS -c "$src" -o "$work/$name.o"
  $LLD -T "$HERE/gba.ld" "$work/crt0.o" "$work/gba.o" "$work/$name.o" -o "$work/$name.elf"
  llvm-objcopy -O binary "$work/$name.elf" "$work/$name.gba"
  python3 - "$work/$name.gba" "$name" <<'PY'
import sys
path, name = sys.argv[1], sys.argv[2]
rom = bytearray(open(path, 'rb').read())
title = name.upper().encode()[:12]
rom[0xA0:0xAC] = title.ljust(12, b'\0')
rom[0xAC:0xB0] = b'BNCH'
rom[0xB2] = 0x96
rom[0xBD] = (-(sum(rom[0xA0:0xBD]) + 0x19)) & 0xFF
open(path, 'wb').write(rom)
PY
  cp "$work/$name.gba" "$OUT/$name.gba"
done
ls "$OUT"
