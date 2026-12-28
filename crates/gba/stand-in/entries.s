@ What the CPU runs when it enters the stand-in BIOS: the interrupt handler, the table of
@ entries the emulator jumps through, the waits, and the way in and out of the sound calls.
@
@ The emulator jumps to an entry in supervisor mode with interrupts masked, the caller's
@ registers in place, its address in lr and its CPSR in the SPSR. An entry leaves by branching
@ to SWI_RETURN, where the emulator has `movs pc, lr`.

        .syntax unified
        .arch   armv4t
        .arm

        .equ    SWI_RETURN, 0x188
        .equ    IO, 0x04000000
        .equ    IME, 0x208
        .equ    HALTCNT, 0x301
        .equ    WAIT_FLAGS, -8          @ from IO: a mirror of 0x03007FF8
        .equ    SUPERVISOR, 0x93        @ with interrupts masked

@ Idle cycles that bring the waits to the console's times, one cycle each.
        .equ    HALT_BEFORE, 18         @ before the write that halts
        .equ    HALT_AFTER, 5           @ from waking to the way out
        .equ    CUSTOM_HALT_BEFORE, 14
        .equ    CUSTOM_HALT_AFTER, 5
        .equ    WAIT_BEFORE, 18         @ before IntrWait first turns IME off
        .equ    WAIT_FIRST_LOOK, 1      @ on top, if it doesn't drop old flags
        .equ    WAIT_WOKEN, 4           @ from waking to a look at the flags
        .equ    WAIT_DROPPED, 3         @ from IME back on to the halt, after dropping old flags
        .equ    WAIT_AGAIN, 2           @ the same after a look that found nothing
        .equ    WAIT_AFTER, 7           @ from IME back on to the way out

        .macro  idle count
        .rept   \count
        mov     r0, r0
        .endr
        .endm

@ Into system mode with the caller's interrupt mask, so that its handler can come. Its
@ handler may use an SWI, which takes the supervisor's lr and SPSR: they are kept on the
@ supervisor's stack, which has room for four words at each of four levels.
        .macro  enter scratch, other
        push    {\scratch, \other, lr}
        mrs     \scratch, spsr
        push    {\scratch}
        and     \scratch, \scratch, #0x80
        orr     \scratch, \scratch, #0x1F
        msr     cpsr_c, \scratch
        .endm

        .macro  leave scratch, other
        msr     cpsr_c, #SUPERVISOR
        pop     {\scratch}
        msr     spsr_cxsf, \scratch
        pop     {\scratch, \other, lr}
        b       SWI_RETURN
        .endm

@ With IME off meanwhile, clears those of the flags in r1 that are set and leaves them in r0,
@ Z set if there were none.
        .macro  take_flags
        strb    r3, [r12, #IME]
        ldrh    r2, [r12, #WAIT_FLAGS]
        ands    r0, r2, r1
        eorne   r2, r2, r0
        strhne  r2, [r12, #WAIT_FLAGS]
        strb    r4, [r12, #IME]
        .endm

        .section .vector, "ax"
        b       on_interrupt

@ The interrupt handler as GBATEK lists it: games rely on what it leaves on the stack and in lr.
        .section .interrupt, "ax"
        .global on_interrupt
on_interrupt:
        stmfd   sp!, {r0-r3, r12, lr}
        mov     r0, #IO
        add     lr, pc, #0
        ldr     pc, [r0, #-4]           @ the game's handler, at 0x03FFFFFC
        ldmfd   sp!, {r0-r3, r12, lr}
        subs    pc, lr, #4
        .word   0
        .word   0xE55EC002              @ games read this one back

        .section .entries, "ax"
        .word   intr_wait, vblank_wait, halt, custom_halt, sound_call

        .text
halt:
        enter   r11, r12
        idle    HALT_BEFORE
        mov     r12, #IO
        mov     r11, #0
        strb    r11, [r12, #HALTCNT]
        idle    HALT_AFTER
        leave   r11, r12

custom_halt:
        enter   r11, r12
        idle    CUSTOM_HALT_BEFORE
        mov     r12, #IO
        mov     r11, #0
        strb    r11, [r12, #HALTCNT]
        idle    CUSTOM_HALT_AFTER
        leave   r11, r12

vblank_wait:
        mov     r0, #1
        mov     r1, #1
intr_wait:
        enter   r2, r12
        push    {r4}
        mov     r12, #IO
        mov     r3, #0
        mov     r4, #1
        idle    WAIT_BEFORE
        cmp     r0, #0
        beq     2f
        take_flags
        idle    WAIT_DROPPED
@ An interrupt that waited for IME comes before this, and the halt follows all the same, even if
@ its handler set the flag: the console sleeps through it too, and games' timing shows it.
1:      strb    r3, [r12, #HALTCNT]
        idle    (WAIT_WOKEN - WAIT_FIRST_LOOK)
2:      idle    WAIT_FIRST_LOOK
        take_flags
        bne     3f
        idle    WAIT_AGAIN
        b       1b
3:      idle    WAIT_AFTER
        pop     {r4}
        leave   r2, r12

@ The sound calls: finds which from the caller's SWI and runs its function on the caller's
@ stack. r0 to r3 reach the function, which gives back r0, r1 and r3.
sound_call:
        push    {r11, r12, lr}
        ldrb    r12, [lr, #-2]
        mrs     r11, spsr
        push    {r11}
        and     r11, r11, #0x80
        orr     r11, r11, #0x1F
        msr     cpsr_c, r11
        push    {r2, lr}
        sub     r12, r12, #0x1A
        cmp     r12, #(0x2A - 0x1A)
        adr     r11, sound_functions
        ldrls   r11, [r11, r12, lsl #2]
        movls   lr, pc
        bxls    r11
        pop     {r2, lr}
        leave   r11, r12

sound_functions:
        .word   sound_init, sound_mode, sound_main, sound_vsync         @ 0x1A
        .word   silence_voices, does_nothing, player_open, player_start @ 0x1E
        .word   player_stop, player_continue, player_fade_out           @ 0x22
        .word   does_nothing, does_nothing, does_nothing                @ 0x25
        .word   sound_vsync_off, sound_vsync_on, give_jump_list         @ 0x28

@ invoke(a, b, c, function): calls a function that may be the game's own, ARM or Thumb. Each
@ gets a return address in its own state, since a Thumb one that returns by `pop {pc}` stays in
@ Thumb. A null one is skipped.
        .global invoke
        .type   invoke, %function
invoke:
        cmp     r3, #0
        bxeq    lr
        tst     r3, #1
        bxeq    r3
        push    {r3, lr}
        adr     lr, 1f + 1
        bx      r3
        .thumb
        .balign 4
1:      bx      pc
        nop
        .arm
        pop     {r3, lr}
        bx      lr
