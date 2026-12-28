/* Where everything goes in the BIOS. What the emulator keeps for itself (0x00-0x17, 0x1C-0x3F,
   0x188-0x193 and 0x300-0x3FF) gets nothing: build.sh checks that it came out zero. */
ENTRY(on_interrupt)
SECTIONS {
    .vector 0x18 : { *(.vector) }
    .interrupt 0x128 : { *(.interrupt) }
    .entries 0x400 : { KEEP(*(.entries)) *(.text .text.* .rodata .rodata.*) }
    .writable : { *(.data .data.* .bss .bss.* COMMON) }
    /DISCARD/ : { *(.comment .note* .ARM.*) }
}
ASSERT(SIZEOF(.vector) == 4, "the vector is one branch")
ASSERT(SIZEOF(.interrupt) == 0x20, "the interrupt handler's layout is public")
ASSERT(SIZEOF(.writable) == 0, "a BIOS has no memory of its own for variables")
ASSERT(ADDR(.entries) + SIZEOF(.entries) <= 0x4000, "the BIOS is over 16 KiB")
