@ A parent that boots a cartless child over the cable in multi-player mode: the start of the
@ transfer by hand, as GBATEK's "BIOS Multi Boot (Single Game Pak)" lays it out, then SWI 0x25
@ for the rest. The program it sends is the one at 0x080000C0 here, which, run at 0x020000C0
@ on the child, marks itself done at 0x03000000 with the boot mode and ID the BIOS left.
@ The parent marks itself done there too, with what SWI 0x25 returned, and logs every reply of
@ the start at 0x02000000.
@ The header's logo and checksum are left for whoever loads it to fill in.
@ Build: see build.sh.
    .arm
    .text
rom:
    b parent
    .space 0xBC

@ The program sent: its own entry, boot mode and ID that the child's BIOS fills in, then code.
payload:
    b child
    .byte 0, 0
    .balign 4
child:
    @ The registers as the BIOS left them, at 0x0300003C: r0-r14 and the CPSR.
    str r0, saved
    ldr r0, =0x03000040
    stmia r0, {r1-r14}
    ldr r1, saved
    str r1, [r0, #-4]
    mrs r1, cpsr
    str r1, [r0, #56]
    ldr r0, =0x03000000
    sub r1, pc, #8              @ where this instruction runs
    str r1, [r0, #12]
    ldr r1, =0x020000C4
    ldrb r2, [r1]
    str r2, [r0, #4]
    ldrb r2, [r1, #1]
    str r2, [r0, #8]
    mov r2, #1
    str r2, [r0]
1:  b 1b
    .pool
    @ Something to carry beyond the code, which the test checks arrived whole.
    .set k, 0
    .rept 0x40
    .word (0x9E3779B9 * k + 0x7F4A7C15) & 0xFFFFFFFF
    .set k, k + 1
    .endr
saved:
    .word 0
    .balign 16
payload_end:

@ The transfer mode for SWI 0x25, which a test may change: 0 and 2 normal mode at 256 KHz and
@ 2 MHz, 1 multi-player.
mode:
    .word 1
parent:
    ldr r11, =0x04000100
    mov r0, #0
    strh r0, [r11, #0x34]       @ RCNT: serial
    ldr r4, mode
    cmp r4, #1
    ldreq r0, =0x2003           @ multi-player, 115200 bps
    ldrne r0, =0x1001           @ normal, 32 bits, 256 KHz
    strh r0, [r11, #0x28]
    ldr r10, =0x02000000
    ldr r9, =0x7202

    @ 0x6200 until the child answers 0x7202 sixteen times running.
restart:
    mov r8, #0
1:  ldr r0, =0x6200
    bl transfer
    cmp r0, r9
    movne r8, #0
    addeq r8, r8, #1
    cmp r8, #16
    blt 1b

    ldr r0, =0x6102
    bl transfer
    cmp r0, r9
    bne restart

    @ The header, a halfword at a time.
    mov r7, #0x08000000
2:  ldrh r0, [r7], #2
    bl transfer
    and r0, r7, #0xFF
    cmp r0, #0xC0
    blt 2b

    ldr r0, =0x6200
    bl transfer
    ldr r0, =0x6202
    bl transfer

    @ The palette until the child sends its random byte.
3:  ldr r0, =0x63D1
    bl transfer
    and r1, r0, #0xFF00
    cmp r1, #0x7300
    bne 3b
    and r6, r0, #0xFF           @ client_data[1]
    add r5, r6, #0x0F           @ 0x11 + client_data[1] + 0xFF + 0xFF, as a byte
    and r5, r5, #0xFF           @ handshake_data
    orr r0, r5, #0x6400
    bl transfer

    @ MultiBootParam, at 0x03000100.
    ldr r0, =0x03000100
    strb r5, [r0, #0x14]
    strb r6, [r0, #0x19]
    mov r1, #0xFF
    strb r1, [r0, #0x1A]
    strb r1, [r0, #0x1B]
    mov r1, #0xD1
    strb r1, [r0, #0x1C]
    mov r1, #2
    strb r1, [r0, #0x1E]
    ldr r1, =0x080000C0
    str r1, [r0, #0x20]
    ldr r1, =payload_end
    str r1, [r0, #0x24]
    @ V-blanks counted while it runs, to see whether it lets interrupts in.
    ldr r1, =0x03007FFC
    adr r2, vblank
    str r2, [r1]
    ldr r1, =0x04000000
    mov r2, #8
    strh r2, [r1, #4]           @ DISPSTAT: V-blank interrupt
    mov r2, #1
    add r3, r1, #0x200
    strh r2, [r3]               @ IE: V-blank
    str r2, [r3, #8]            @ IME
    ldr r3, =0x03000010
    mov r2, #0
    str r2, [r3]
    mov r1, r4
    swi 0x250000

    ldr r4, =0x03000000
    str r0, [r4, #4]
    str r1, [r4, #0x18]         @ and what it left in r1-r3
    str r2, [r4, #0x1C]
    str r3, [r4, #0x20]
    ldr r1, [r4, #0x10]
    str r1, [r4, #0x14]         @ V-blanks during the call
    mov r1, r4
    mov r0, #1
    str r0, [r1]
4:  b 4b

vblank:
    ldr r0, =0x03000010
    ldr r1, [r0]
    add r1, r1, #1
    str r1, [r0]
    mov r0, #0x04000000
    mov r1, #1
    strh r1, [r0, #-8]          @ the BIOS's copy of IF
    add r0, r0, #0x200
    strh r1, [r0, #2]           @ IF
    bx lr

@ Sends r0 and gives back the child's halfword in r0, logging it: in normal mode, a word with
@ r0 below and the reply above.
transfer:
    cmp r4, #1
    strne r0, [r11, #0x20]
    strheq r0, [r11, #0x2A]
    ldrh r0, [r11, #0x28]
    orr r0, r0, #0x80
    strh r0, [r11, #0x28]
1:  ldrh r0, [r11, #0x28]
    tst r0, #0x80
    bne 1b
    ldr r0, =200                @ GBATEK's 36 us, and then some
2:  subs r0, r0, #1
    bne 2b
    ldrh r0, [r11, #0x22]
    ldr r1, =0x02000400
    cmp r10, r1
    strhlt r0, [r10], #2
    bx lr
    .pool
