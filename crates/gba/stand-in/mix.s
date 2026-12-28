@ The mixing loops, in ARM code for speed: address 0 gives a word in a cycle.

        .syntax unified
        .arch   armv4t
        .arm
        .text

        .equ    LEFT_SIDE, 0x630        @ from the right speaker's buffer to the left's

@ Offsets in the structures that driver.h describes.
        .equ    AREA_RATE, 0x14
        .equ    AREA_STEP, 0x18
        .equ    VOICE_VOLUMES, 10
        .equ    VOICE_REMAINING, 24
        .equ    VOICE_BETWEEN, 28
        .equ    VOICE_FREQUENCY, 32
        .equ    VOICE_WAVE, 36
        .equ    VOICE_POSITION, 40
        .equ    WAVE_LOOP_START, 8
        .equ    WAVE_LENGTH, 12
        .equ    WAVE_SAMPLES, 16

@ clear_words(at, bytes): zeroes a multiple of four bytes.
        .global clear_words
        .type   clear_words, %function
clear_words:
        push    {r4-r8, lr}
        mov     r2, #0
        mov     r3, #0
        mov     r4, #0
        mov     r5, #0
        mov     r6, #0
        mov     r7, #0
        mov     r8, #0
        mov     r12, #0
        subs    r1, r1, #32
        blo     2f
1:      stmia   r0!, {r2-r8, r12}
        subs    r1, r1, #32
        bhs     1b
2:      adds    r1, r1, #32
3:      strne   r2, [r0], #4
        subsne  r1, r1, #4
        bne     3b
        pop     {r4-r8, lr}
        bx      lr

@ Adds sample \s, scaled, to both speakers' buffers, whatever its address.
        .macro  add_sample s, out, right, left, product, old
        ldrb    \old, [\out]
        mul     \product, \right, \s
        add     \old, \old, \product, lsr #8
        strb    \old, [\out], #1
        ldrb    \old, [\out, #(LEFT_SIDE - 1)]
        mul     \product, \left, \s
        add     \old, \old, \product, lsr #8
        strb    \old, [\out, #(LEFT_SIDE - 1)]
        .endm

@ mix_plain(samples, out, count, voice): one sample of the wave for each of the output's. The
@ count is not 0.
        .global mix_plain
        .type   mix_plain, %function
mix_plain:
        push    {r4-r6, lr}
        ldrb    r4, [r3, #VOICE_VOLUMES]
        ldrb    r5, [r3, #(VOICE_VOLUMES + 1)]
1:      ldrsb   r3, [r0], #1
        add_sample r3, r1, r4, r5, r12, r6
        subs    r2, r2, #1
        bne     1b
        pop     {r4-r6, lr}
        bx      lr

@ mix_resampled(voice, out, count, area): a wave at the voice's own frequency, drawing straight
@ lines between its samples. `out` is a word's address, and `count` a multiple of 4 and not 0.
@ Returns 0 if the wave ended, having stored nothing; else stores where it got to.
@
@ How far an output is from one sample to the next is q * step, in 2^23ths, with q (the voice's
@ `between`) going up by the frequency at each output and down by the rate at each sample. All three are multiplied by the step beforehand, so that an output
@ takes one multiplication less; the caller sees to it that none of them overflows, that the step
@ isn't 0 and that no more than 63 samples go by between two outputs. The q to
@ store follows from how many samples went by: position less origin, which a loop moves.
@
@ The outputs go four at a time, a word of each speaker's. Each time the word turns by a byte
@ and the next one is added at its top, where a carry falls off instead of reaching a neighbour.
out     .req    r0
to_go   .req    r1                      @ outputs in the low half; the top byte is a mask, 0xFF
volumes .req    r2                      @ right, and left in the upper half
ahead   .req    r3                      @ where the sample after this one is
now     .req    r4
rise    .req    r5                      @ from this sample to the next
phase   .req    r6
advance .req    r7
whole   .req    r8                      @ the phase at which the next sample comes
remain  .req    r9
right   .req    r10
left    .req    r11
sample  .req    r12
both    .req    lr                      @ the sample at both volumes
        .equ    AT_VOICE, 0
        .equ    AT_COUNT, 4
        .equ    AT_AREA, 8
        .equ    AT_ORIGIN, 12
        .equ    PAST_ONE, 24            @ the bytes from 1 to 2 in `output`

        .macro  output
        cmp     phase, whole
        blo     2f
        cmp     phase, whole, lsl #1
        blhs    pass_many               @ which returns to 2
1:      sub     phase, phase, whole
        add     now, now, rise
        ldrsb   rise, [ahead, #1]!
        sub     rise, rise, now
        subs    remain, remain, #1
        bleq    wave_end
2:      mul     sample, phase, rise     @ in this order: the time goes by the last operand
        add     sample, now, sample, asr #23
        mul     both, volumes, sample
        and     sample, to_go, both, lsl #16
        add     right, sample, right, ror #8
        add     both, both, #0x8000     @ the right half may be below 0, and have borrowed
        and     both, both, #0xFF000000
        add     left, both, left, ror #8
        add     phase, phase, advance
        .endm

        .global mix_resampled
        .type   mix_resampled, %function
mix_resampled:
        push    {r4-r11, lr}
        ldr     r12, [r0, #VOICE_POSITION]
        push    {r0, r2, r3, r12}
        mov     lr, r0
        ldr     r10, [r3, #AREA_STEP]
        ldr     r11, [r3, #AREA_RATE]
        mul     whole, r11, r10
        ldr     r11, [lr, #VOICE_FREQUENCY]
        mul     advance, r11, r10
        ldr     r11, [lr, #VOICE_BETWEEN]
        mul     phase, r11, r10
        ldr     remain, [lr, #VOICE_REMAINING]
        mov     out, r1
        orr     to_go, r2, #0xFF000000
        ldrb    r10, [lr, #VOICE_VOLUMES]
        ldrb    r11, [lr, #(VOICE_VOLUMES + 1)]
        orr     volumes, r10, r11, lsl #16
        mov     ahead, r12
        ldrsb   now, [ahead]
        ldrsb   rise, [ahead, #1]!
        sub     rise, rise, now
3:      ldr     right, [out]
        ldr     left, [out, #LEFT_SIDE]
        output
        output
        output
        output
        str     left, [out, #LEFT_SIDE]
        str     right, [out], #4
        sub     to_go, to_go, #4
        movs    sample, to_go, lsl #16
        bne     3b

        pop     {r0, r1, r2, r12}       @ voice, count, area, origin
        cmp     remain, #0
        beq     4f
        sub     ahead, ahead, #1        @ where this sample is
        str     ahead, [r0, #VOICE_POSITION]
        str     remain, [r0, #VOICE_REMAINING]
        sub     r12, ahead, r12
        ldr     r4, [r2, #AREA_RATE]
        ldr     r5, [r0, #VOICE_FREQUENCY]
        ldr     r6, [r0, #VOICE_BETWEEN]
        mla     r7, r5, r1, r6
        mul     r8, r4, r12
        sub     r7, r7, r8
        str     r7, [r0, #VOICE_BETWEEN]
        mov     r0, #1
4:      moveq   r0, #0
        pop     {r4-r11, lr}
        bx      lr

@ If the phase is at least 2^\bit samples on, passes that many and counts them in `now`.
        .macro  pass bit
        cmp     phase, whole, lsl #\bit
        subhs   phase, phase, whole, lsl #\bit
        addhs   now, now, #(1 << \bit)
        .endm

@ Goes on by the `now` samples just counted, to the end of `output`'s passing.
        .macro  go_on
        add     ahead, ahead, now
        subs    remain, remain, now
        bls     4f
        ldrsb   now, [ahead, #-1]
        ldrsb   rise, [ahead]
        sub     rise, rise, now
        add     pc, lr, #PAST_ONE
        .endm

@ Two samples to 63 went by since the last output. Only the two around the next one are read:
@ one at a time, a high note would take several times as long as a low one. 2 and 3, an octave
@ up, are the usual ones and have the shortest way.
pass_many:
        cmp     phase, whole, lsl #2
        bhs     1f
        sub     phase, phase, whole, lsl #1
        mov     now, #2
        pass    0
        go_on
1:      mov     now, #0
        cmp     phase, whole, lsl #3
        blo     2f
        pass    5
        pass    4
        pass    3
2:      pass    2
        pass    1
        pass    0
        go_on
4:      add     lr, lr, #PAST_ONE

@ The wave's last sample went by, and `remain` is how far beyond it that got, 0 or negative:
@ back to its loop, and as far into it. A wave that has none, or an empty one, goes on as silence
@ to the end of this word, which is made the last; `remain` is 0 then to tell.
wave_end:
        ldr     sample, [sp, #AT_VOICE]
        ldrb    now, [sample]
        tst     now, #0x10
        beq     5f
        ldr     sample, [sample, #VOICE_WAVE]
        ldr     now, [sample, #WAVE_LOOP_START]
        ldr     rise, [sample, #WAVE_LENGTH]
        subs    rise, rise, now         @ the loop's length
        bls     5f
        add     sample, sample, now
        rsb     now, remain, #0
        cmp     now, rise
        blo     3f
        .irp    bit, 5, 4, 3, 2, 1, 0   @ whole turns; it's below 64, so these don't overflow
        cmp     now, rise, lsl #\bit
        subhs   now, now, rise, lsl #\bit
        .endr
3:      sub     remain, rise, now
        add     sample, sample, now
        add     sample, sample, #(WAVE_SAMPLES + 1)
        ldr     now, [sp, #AT_ORIGIN]
        sub     rise, sample, ahead     @ how far back this goes
        add     now, now, rise
        str     now, [sp, #AT_ORIGIN]
        mov     ahead, sample
        ldrsb   now, [ahead, #-1]
        ldrsb   rise, [ahead]
        sub     rise, rise, now
        bx      lr
5:      mov     remain, #0
        mov     now, #0
        mov     rise, #0
        mov     phase, #0
        mov     advance, #0
        mov     to_go, #0xFF000000
        orr     to_go, to_go, #4
        bx      lr
