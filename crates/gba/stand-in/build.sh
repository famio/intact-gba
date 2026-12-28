#!/bin/sh
# Builds the stand-in BIOS, bios.bin, which is in the repository so that the core builds without
# an ARM compiler. Needs Docker, for devkitARM. DOCKER is the command to run it with, such as
# "sudo docker".
#
# Save states keep the CPU's place inside this image, and games' memory the addresses of its
# functions. So once a bios.bin has been released, a rebuild that changes it needs the version in
# ../src/state.rs raised.
set -eu
cd "$(dirname "$0")"
IMAGE=${DEVKITARM_IMAGE:-devkitpro/devkitarm@sha256:116afba8df8453961de2936ffab20dd441edf4d682856c1ec8b0e53d7ed0bbf5}
# No libgcc: anything the code would take from a library fails the link.
${DOCKER:-docker} run --rm -e LISTING="${LISTING:-}" -v "$PWD:/bios" -w /bios "$IMAGE" sh -euc '
  PATH=$PATH:/opt/devkitpro/devkitARM/bin
  arm-none-eabi-gcc -march=armv4t -marm -mthumb-interwork -O2 -ffreestanding -nostdlib \
    -fno-strict-aliasing -fno-delete-null-pointer-checks -fno-tree-loop-distribute-patterns \
    -fno-toplevel-reorder -Wall -Wextra -Werror -Wl,--no-warn-rwx-segments -Wl,-T,link.ld \
    entries.s mix.s driver.c -o /tmp/bios.elf
  arm-none-eabi-objcopy -O binary --gap-fill 0 /tmp/bios.elf /tmp/sections.bin
  # The file starts at the first section, 0x18.
  { head -c 24 /dev/zero; cat /tmp/sections.bin; } > /tmp/bios.bin
  zero() {
    if [ "$(tail -c +$(($1 + 1)) /tmp/bios.bin | head -c $(($2 - $1)) | tr -d "\000" | wc -c)" != 0 ]; then
      echo "the image uses $1 to $2, which are the emulator'"'"'s" >&2
      exit 1
    fi
  }
  zero 0x00 0x18
  zero 0x1C 0x40
  zero 0x188 0x194
  zero 0x300 0x400
  size=$(wc -c < /tmp/bios.bin)
  if [ "$size" -le $((0x414)) ] || [ "$size" -gt $((0x4000)) ]; then
    echo "the image has $size bytes; it has to be over 1044, where its table ends, and at most 16384" >&2
    exit 1
  fi
  if [ -n "${LISTING:-}" ]; then arm-none-eabi-objdump -d /tmp/bios.elf > bios.lst; fi
  cp /tmp/bios.bin bios.bin
  chown '"$(id -u):$(id -g)"' bios.bin
'
ls -l bios.bin
