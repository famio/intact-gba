@ A game that looks for the Game Boy Player the way GBATEK's "GBA Gameboy Player" section says:
@ it reads the buttons each frame until all four directions are held, then answers the Player's
@ words on the serial port with the replies GBATEK lists, asking for the motor while A is held.
@ It keeps at 0x03000000 the frame it found the Player in (counting from 1), at 0x03000004 how
@ many words came in, and at 0x03000008 the last.
@ Build: see build.sh.
    .arm
    .text
    b start
    .space 0xA8
    .ascii "AX4J"               @ the game code, at 0xAC
    .space 0x10
start:
    ldr r10, =0x03000000
    ldr r11, =0x04000000
    ldr r7, =0x04000130         @ KEYINPUT
    mov r8, #0                  @ frames
look:
1:  ldrh r0, [r11, #6]          @ VCOUNT: wait for line 160
    cmp r0, #160
    bne 1b
    add r8, r8, #1
    ldrh r0, [r7]
    tst r0, #0xF0
    beq found
2:  ldrh r0, [r11, #6]          @ out of line 160
    cmp r0, #160
    beq 2b
    b look

found:
    str r8, [r10]
    add r11, r11, #0x100
    mov r0, #0
    strh r0, [r11, #0x34]       @ RCNT: serial
    ldr r0, =0x5008             @ normal 32-bit, the other end's clock, SO high, IRQ
    strh r0, [r11, #0x28]
    mov r1, #0                  @ the first reply: whatever
    mov r9, #0                  @ words in
send:
    str r1, [r11, #0x20]
    ldrh r0, [r11, #0x28]
    orr r0, r0, #0x80
    strh r0, [r11, #0x28]
1:  ldrh r0, [r11, #0x28]
    tst r0, #0x80
    bne 1b
    ldr r2, [r11, #0x20]
    add r9, r9, #1
    str r9, [r10, #4]
    str r2, [r10, #8]
    @ The reply: from the table, or "NI" again for a word it doesn't list.
    adr r3, table
    ldr r1, =0x494EB6B1
2:  ldr r4, [r3], #8
    cmp r4, #0
    beq send
    cmp r4, r2
    bne 2b
    ldr r1, [r3, #-4]
    ldr r4, =0x30000003
    cmp r2, r4
    bne send
    ldrh r0, [r7]               @ A held asks for the motor
    tst r0, #1
    orreq r1, r1, #0x22
    b send

table:
    .word 0xB6B1494E, 0x544EB6B1
    .word 0xB6B1544E, 0x544EABB1
    .word 0xABB1544E, 0x4E45ABB1
    .word 0xABB14E45, 0x4E45B1BA
    .word 0xB1BA4E45, 0x4F44B1BA
    .word 0xB1BA4F44, 0x4F44B0BB
    .word 0xB0BB4F44, 0x8000B0BB
    .word 0xB0BB8002, 0x10000010
    .word 0x10000010, 0x20000013
    .word 0x20000013, 0x40000004
    .word 0x30000003, 0x40000004
    .word 0
    .pool
