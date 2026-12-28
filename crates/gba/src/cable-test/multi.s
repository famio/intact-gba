@ Multi-player mode over the cable, polling, no interrupts. Both consoles run this; SIOCNT's
@ SI bit tells the parent from the child. The parent sends 0x1000+k in transfer k and the child
@ 0x2000+k; each logs SIOMULTI0 and SIOMULTI1 after each transfer at 0x02000000.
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
    ldrh r0, [r11, #0x20]
    ldrh r1, [r11, #0x22]
    strh r0, [r10], #2
    strh r1, [r10], #2
    add r8, r8, #1
    ldr r2, =3000               @ time for the child to take it in
3:  subs r2, r2, #1
    bne 3b
    cmp r8, #64
    blt parent
    b done

child:
    orr r1, r8, #0x2000
    strh r1, [r11, #0x2A]
1:  ldrh r0, [r11, #0x28]
    tst r0, #0x80
    beq 1b
2:  ldrh r0, [r11, #0x28]
    tst r0, #0x80
    bne 2b
    ldrh r0, [r11, #0x20]
    ldrh r1, [r11, #0x22]
    strh r0, [r10], #2
    strh r1, [r10], #2
    add r8, r8, #1
    cmp r8, #64
    blt child

done:
    ldr r0, =0x03000000
    mov r1, #1
    str r1, [r0]
4:  b 4b
    .pool
