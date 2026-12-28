@ Multi-player mode where both consoles run long immediate DMA copies between transfers, of
@ sizes that move on each time, so the copies cross the cable's limits and the frames' ends.
@ The parent sends 0x1000+k in transfer k, the child 0x2000+k; each logs what it gets, and the
@ keys then, at 0x02000000.
@ Build: see build.sh.
    .arm
    .text
start:
    ldr r11, =0x04000100
    mov r0, #0
    strh r0, [r11, #0x34]       @ RCNT: serial
    ldr r0, =0x2003             @ multi-player, 115200 bps
    strh r0, [r11, #0x28]
    ldr r10, =0x02000000
    ldr r9, =0x040000D4         @ DMA3
    mov r8, #0
    ldrh r0, [r11, #0x28]
    tst r0, #4
    bne child

parent:
1:  ldrh r0, [r11, #0x28]       @ until the child is in multi-player mode too
    tst r0, #8
    beq 1b
    orr r1, r8, #0x1000
    strh r1, [r11, #0x2A]
    ldrh r0, [r11, #0x28]
    orr r0, r0, #0x80
    strh r0, [r11, #0x28]
2:  ldrh r0, [r11, #0x28]
    tst r0, #0x80
    bne 2b
    ldrh r1, [r11, #0x22]
    bl log
    bl copy
    b parent

child:
    orr r1, r8, #0x2000
    strh r1, [r11, #0x2A]
1:  ldrh r0, [r11, #0x28]
    tst r0, #0x80
    beq 1b
2:  ldrh r0, [r11, #0x28]
    tst r0, #0x80
    bne 2b
    ldrh r1, [r11, #0x20]
    bl log
    bl copy
    b child

log:
    and r0, r8, #0xFF
    add r0, r10, r0, lsl #2
    strh r1, [r0]
    ldrh r1, [r11, #0x30]       @ KEYINPUT, which changes where frames end
    strh r1, [r0, #2]
    add r8, r8, #1
    bx lr

@ Copies 0x600 + 0x1300 * (k % 7) words from the cartridge to EWRAM at 0x02010000.
copy:
    mov r0, r8
    mov r2, #0
1:  cmp r0, #7
    subge r0, r0, #7
    bge 1b
    ldr r1, =0x1300
    mul r2, r0, r1
    add r2, r2, #0x600
    ldr r0, =0x08000000
    str r0, [r9]
    ldr r0, =0x02010000
    str r0, [r9, #4]
    orr r2, r2, #0x84000000     @ enable, words, at once
    str r2, [r9, #8]
    bx lr
    .pool
