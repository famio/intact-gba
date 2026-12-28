    .section .crt0, "ax"
    .arm
    .global _start
_start:
    b 1f
    .fill 188, 1, 0          @ the header, filled in by build.sh
1:
    mov r0, #0x12            @ IRQ mode stack
    msr cpsr_c, r0
    ldr sp, =0x03007FA0
    mov r0, #0x1F            @ system mode, IRQs on
    msr cpsr_c, r0
    ldr sp, =0x03007F00
    ldr r0, =__iwram_load
    ldr r1, =__iwram_start
    ldr r2, =__iwram_end
2:  cmp r1, r2
    ldrlo r3, [r0], #4
    strlo r3, [r1], #4
    blo 2b
    ldr r1, =__bss_start
    ldr r2, =__bss_end
    mov r3, #0
3:  cmp r1, r2
    strlo r3, [r1], #4
    blo 3b
    ldr r0, =main
    mov lr, pc
    bx r0
4:  b 4b
    .pool
