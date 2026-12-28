@ Normal mode, 32 bits, over the cable, polling. The word at 0x08000004 says which end this
@ is: 0 clocks the transfers (internal clock, waiting for SI low each time), 1 takes them
@ (external clock, SO low while ready). The master sends 0xA0000000+k, the slave 0xB0000000+k;
@ each logs what came in at 0x02000000.
    .arm
    .text
    b start
role:
    .word 0
start:
    ldr r11, =0x04000100
    mov r0, #0
    strh r0, [r11, #0x34]
    ldr r10, =0x02000000
    mov r8, #0
    ldr r0, role
    cmp r0, #0
    bne slave

    ldr r0, =0x1001             @ 32 bits, internal clock at 256 kHz
    strh r0, [r11, #0x28]
    ldr r2, =2000               @ SO is low until the slave sets it up
0:  subs r2, r2, #1
    bne 0b
master:
1:  ldrh r0, [r11, #0x28]       @ until the slave is ready
    tst r0, #4
    bne 1b
    orr r1, r8, #0xA0000000
    str r1, [r11, #0x20]
    ldr r0, =0x1081
    strh r0, [r11, #0x28]
2:  ldrh r0, [r11, #0x28]
    tst r0, #0x80
    bne 2b
    ldr r0, [r11, #0x20]
    str r0, [r10], #4
    add r8, r8, #1
    cmp r8, #64
    blt master
    b done

slave:
    ldr r0, =0x1008             @ 32 bits, external clock, SO high: not ready
    strh r0, [r11, #0x28]
1:  orr r1, r8, #0xB0000000
    str r1, [r11, #0x20]
    ldr r0, =0x1000             @ SO low: ready
    strh r0, [r11, #0x28]
    ldr r0, =0x1088             @ start; SO high once it's done
    strh r0, [r11, #0x28]
2:  ldrh r0, [r11, #0x28]
    tst r0, #0x80
    bne 2b
    ldr r0, [r11, #0x20]
    str r0, [r10], #4
    add r8, r8, #1
    ldr r2, =500                @ a while before ready again
3:  subs r2, r2, #1
    bne 3b
    cmp r8, #64
    blt 1b

done:
    ldr r0, =0x03000000
    mov r1, #1
    str r1, [r0]
4:  b 4b
    .pool
