@ A Card e-Reader's own game, as GBATEK's flowcharts have it look through the camera: it powers
@ the scanner on, writes and reads back two of the camera's registers over its two wires, puts
@ in the calibration from flash, and then takes each line by DMA3 in the cartridge's interrupt.
@ Frames go round 0x02000000 in 16 places 0x2800 apart. In IWRAM: +0 the next line, +4 frames
@ taken, +8 the two registers read back, +12 whether the camera missed acknowledging a byte.
@ Build: see build.sh.
    .arm
    .text
start:
    b main
    .org 0xAC
    .ascii "PSAE"
    .org 0xC0
    .ascii "FLASH1M_V103"
main:
    ldr sp, =0x03007F00
    ldr r11, =0x04000000
    mov r10, #0x03000000
    ldr r9, =0x0E00FFB0
    ldr r0, =isr
    ldr r1, =0x03007FFC
    str r0, [r1]
    ldr r0, =0x5803
    ldr r1, =0x04000204
    strh r0, [r1]

    ldr r2, =0x0DFA0000         @ power on
    mov r0, #2
    strh r0, [r2]
    mov r0, #0x40
    strb r0, [r9]
    mov r0, #0
    strh r0, [r2]
    mov r0, #0x20
    strb r0, [r9, #1]
    mov r0, #0x67
    strb r0, [r9]

    bl begin                    @ registers 10h and 11h
    mov r0, #0x22
    bl send
    mov r0, #0x10
    bl send
    mov r0, #0xA5
    bl send
    mov r0, #0x3C
    bl send
    bl end
    bl begin
    mov r0, #0x22
    bl send
    mov r0, #0x10
    bl send
    bl begin
    mov r0, #0x23
    bl send
    mov r0, #0
    bl receive
    strb r4, [r10, #8]
    mov r0, #1
    bl receive
    strb r4, [r10, #9]
    bl end

    mov r0, #0x77               @ start scanning, still dark
    strb r0, [r9]
    ldr r1, =0x0E00D016
    sub r2, r9, #0x30
    mov r3, #48
1:  ldrb r0, [r1], #1
    strb r0, [r2], #1
    subs r3, r3, #1
    bne 1b
    ldrb r0, [r1, #2]           @ the light's time, at E00D048h
    strb r0, [r9, #2]
    ldrb r0, [r1, #3]
    strb r0, [r9, #3]
    ldr r1, =0x04000200
    mov r0, #0x2000
    strh r0, [r1]
    mov r0, #1
    strh r0, [r1, #8]
    mov r0, #0x7F
    strb r0, [r9]
2:  swi 0x020000                @ halt
    b 2b

isr:
    ldr r0, =0x04000202
    mov r1, #0x2000
    strh r1, [r0]
    mov r3, #0x03000000
    ldr r1, [r3]                @ line
    ldr r2, [r3, #4]            @ frame
    and r2, r2, #15
    add r2, r2, r2, lsl #2
    mov r0, #0x02000000
    add r0, r0, r2, lsl #11
    add r2, r1, r1, lsl #2
    add r0, r0, r2, lsl #3
    ldr r2, =0x040000D4
    str r0, [r2, #4]
    ldr r0, =0x0DFC0000
    str r0, [r2]
    ldr r0, =0x80000014
    str r0, [r2, #8]
    ldr r2, =0x0E00FFB1
    ldrb r0, [r2]
    bic r0, r0, #2
    strb r0, [r2]
    add r1, r1, #1
    cmp r1, #246
    ldreq r2, [r3, #4]
    addeq r2, r2, #1
    streq r2, [r3, #4]
    moveq r1, #0
    str r1, [r3]
    bx lr

@ The two wires, each step a write of 0x60 with data (1), clock (2) and output (4).
begin:
    mov r1, #0x65
    strb r1, [r9]
    mov r1, #0x67
    strb r1, [r9]
    mov r1, #0x66
    strb r1, [r9]
    mov r1, #0x64
    strb r1, [r9]
    bx lr
end:
    mov r1, #0x64
    strb r1, [r9]
    mov r1, #0x66
    strb r1, [r9]
    mov r1, #0x67
    strb r1, [r9]
    bx lr
send:                           @ r0's low byte, then the camera's acknowledgement
    mov r2, #8
1:  mov r1, r0, lsr #7
    and r1, r1, #1
    orr r1, r1, #0x64
    strb r1, [r9]
    orr r1, r1, #2
    strb r1, [r9]
    bic r1, r1, #2
    strb r1, [r9]
    mov r0, r0, lsl #1
    subs r2, r2, #1
    bne 1b
    mov r1, #0x60
    strb r1, [r9]
    mov r1, #0x62
    strb r1, [r9]
    ldrb r2, [r9]
    and r2, r2, #1
    ldrb r3, [r10, #12]
    orr r3, r3, r2
    strb r3, [r10, #12]
    mov r1, #0x60
    strb r1, [r9]
    mov r1, #0x64
    strb r1, [r9]
    bx lr
receive:                        @ into r4, then r0 as the end flag
    mov r2, #8
    mov r4, #0
1:  mov r1, #0x60
    strb r1, [r9]
    mov r1, #0x62
    strb r1, [r9]
    ldrb r3, [r9]
    and r3, r3, #1
    orr r4, r3, r4, lsl #1
    mov r1, #0x60
    strb r1, [r9]
    subs r2, r2, #1
    bne 1b
    orr r1, r0, #0x64
    strb r1, [r9]
    orr r1, r1, #2
    strb r1, [r9]
    bic r1, r1, #2
    strb r1, [r9]
    bx lr
    .pool
