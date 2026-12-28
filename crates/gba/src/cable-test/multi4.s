@ Multi-player mode with up to four consoles, polling, no interrupts. All run this; SIOCNT's
@ SI bit tells the parent from the children. In transfer k the parent sends 0x1000+k and each
@ child (id+1)<<12 + k, its ID read after the transfer before (0xF000+k in the first, before
@ it has one). Each logs SIOMULTI0-3 after each transfer at 0x02000000, 32 transfers.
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
    mov r8, #0
    ldrh r0, [r11, #0x28]
    tst r0, #4
    bne child

parent:
1:  ldrh r0, [r11, #0x28]       @ until every child is in multi-player mode too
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
    bl log
    add r8, r8, #1
    ldr r2, =3000               @ time for the children to take it in
3:  subs r2, r2, #1
    bne 3b
    cmp r8, #32
    blt parent
    b done

child:
    mov r9, #0xF000
1:  orr r1, r8, r9
    strh r1, [r11, #0x2A]
2:  ldrh r0, [r11, #0x28]
    tst r0, #0x80
    beq 2b
3:  ldrh r0, [r11, #0x28]
    tst r0, #0x80
    bne 3b
    bl log
    ldrh r0, [r11, #0x28]       @ the ID, bits 4-5
    and r0, r0, #0x30
    add r0, r0, #0x10
    mov r9, r0, lsl #8
    add r8, r8, #1
    cmp r8, #32
    blt 1b

done:
    ldr r0, =0x03000000
    mov r1, #1
    str r1, [r0]
4:  b 4b

log:
    ldrh r0, [r11, #0x20]
    strh r0, [r10], #2
    ldrh r0, [r11, #0x22]
    strh r0, [r10], #2
    ldrh r0, [r11, #0x24]
    strh r0, [r10], #2
    ldrh r0, [r11, #0x26]
    strh r0, [r10], #2
    bx lr
    .pool
