#!/bin/sh
# Assembles the cable tests' programs into the .bin files the tests load.
set -e
cd "$(dirname "$0")"
for name in multi multi4 normal swi reopen dma multiboot keys gbp scan; do
    llvm-mc --triple=armv4t-none-eabi -filetype=obj "$name.s" -o "/tmp/$name.o"
    ld.lld -Ttext=0x08000000 --entry=0x08000000 "/tmp/$name.o" -o "/tmp/$name.elf"
    llvm-objcopy -O binary "/tmp/$name.elf" "$name.bin"
done
for name in wireless; do
    clang --target=armv4t-none-eabi -mcpu=arm7tdmi -marm -Os -ffreestanding -fno-builtin -fropi \
        -c "$name.c" -o "/tmp/$name.o"
    cat > /tmp/$name.ld <<LD
SECTIONS { . = 0x08000000; .text : { *(.text.start) *(.text*) *(.rodata*) } /DISCARD/ : { *(.ARM*) *(.comment) } }
LD
    ld.lld -T "/tmp/$name.ld" "/tmp/$name.o" -o "/tmp/$name.elf"
    llvm-objcopy -O binary "/tmp/$name.elf" "$name.bin"
done
