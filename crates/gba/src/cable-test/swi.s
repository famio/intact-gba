@ Multi-player mode where the child takes each transfer in its serial interrupt while its main
@ loop sits in long BIOS calls (CpuSet), interrupts let in. The parent sends 0x1000+k in
@ transfer k and logs SIOMULTI1 at 0x02000000; the child sends 0x2000+k and logs SIOMULTI0
@ there, from the handler.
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
    ldrh r1, [r11, #0x22]
    strh r1, [r10], #2
    add r8, r8, #1
    ldr r2, =3000               @ time for the child's handler
3:  subs r2, r2, #1
    bne 3b
    cmp r8, #64
    blt parent
    b done

child:
    ldr r0, =0x2000
    strh r0, [r11, #0x2A]
    ldr r0, =0x03000010         @ the handler's count
    mov r1, #0
    str r1, [r0]
    ldr r0, =0x03007FFC
    ldr r1, =handler
    str r1, [r0]
    ldr r12, =0x04000200
    mov r0, #0x80
    strh r0, [r12]              @ IE: serial
    mov r0, #1
    strh r0, [r12, #8]          @ IME
    ldr r0, =0x6003             @ and the serial interrupt
    strh r0, [r11, #0x28]
1:  ldr r0, =0x08000000         @ CpuSet: 0x4000 words from the cartridge to EWRAM
    ldr r1, =0x02010000
    ldr r2, =0x04004000
    swi 0x0B0000
    ldr r0, =0x03000010
    ldr r0, [r0]
    cmp r0, #64
    blt 1b
    b done

handler:
    ldr r3, =0x04000100
    ldrh r1, [r3, #0x20]        @ SIOMULTI0
    ldr r2, =0x03000010
    ldr r0, [r2]
    ldr r12, =0x02000000
    add r12, r12, r0, lsl #1
    strh r1, [r12]
    add r0, r0, #1
    str r0, [r2]
    ldr r1, =0x2000
    orr r1, r1, r0
    strh r1, [r3, #0x2A]
    ldr r3, =0x04000202
    mov r1, #0x80
    strh r1, [r3]               @ IF: serial taken
    bx lr

done:
    ldr r0, =0x03000000
    mov r1, #1
    str r1, [r0]
4:  b 4b
    .pool
