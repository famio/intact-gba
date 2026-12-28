@ Multi-player transfers without end, each console sending what KEYINPUT reads as it readies
@ the transfer, so what the buttons were changes everything after. Each keeps at 0x03000004 a
@ hash of every pair of halfwords received and at 0x03000008 how many transfers it has seen.
@ Build: see build.sh.
    .arm
    .text
start:
    ldr r11, =0x04000100
    mov r0, #0
    strh r0, [r11, #0x34]       @ RCNT: serial
    ldr r0, =0x2003             @ multi-player, 115200 bps
    strh r0, [r11, #0x28]
    ldr r10, =0x03000000
    ldr r7, =0x04000130         @ KEYINPUT
    mov r8, #0
    mov r9, #0
    ldrh r0, [r11, #0x28]
    tst r0, #4
    bne child

parent:
1:  ldrh r0, [r11, #0x28]       @ until the child is in multi-player mode too
    tst r0, #8
    beq 1b
    ldrh r1, [r7]
    strh r1, [r11, #0x2A]
    ldrh r0, [r11, #0x28]
    orr r0, r0, #0x80
    strh r0, [r11, #0x28]
2:  ldrh r0, [r11, #0x28]
    tst r0, #0x80
    bne 2b
    bl take
    ldr r2, =3000               @ time for the child to take it in
3:  subs r2, r2, #1
    bne 3b
    b parent

child:
    ldrh r1, [r7]
    strh r1, [r11, #0x2A]
1:  ldrh r0, [r11, #0x28]
    tst r0, #0x80
    beq 1b
2:  ldrh r0, [r11, #0x28]
    tst r0, #0x80
    bne 2b
    bl take
    b child

@ Folds SIOMULTI0 and SIOMULTI1 into the hash.
take:
    ldrh r0, [r11, #0x20]
    ldrh r1, [r11, #0x22]
    orr r0, r0, r1, lsl #16
    mov r1, #31
    mla r9, r1, r9, r0
    add r8, r8, #1
    str r9, [r10, #4]
    str r8, [r10, #8]
    bx lr
    .pool
