.section .init,"ax",@progbits
.balign 64
.globl _start
_start:
    csrci mstatus,8
    .option push
    .option norelax
    la gp,__global_pointer$
    .option pop
    la sp,__top
    la t0,irq_entry
    ori t0,t0,3
    csrw mtvec,t0
    la t0,__ldata
    la t1,__data
    la t2,__edata
1:  beq t1,t2,2f
    lw t3,0(t0)
    sw t3,0(t1)
    addi t0,t0,4
    addi t1,t1,4
    j 1b
2:  la t1,__bss
    la t2,__ebss
3:  beq t1,t2,4f
    sw zero,0(t1)
    addi t1,t1,4
    j 3b
4:  tail boot

// Integer ABI caller-save area for non-nesting qualification callbacks.
// The ELF audit verifies the reachable handler contains no FP instructions.
.balign 64
.globl irq_entry
irq_entry:
    addi sp,sp,-64
    sw ra,0(sp)
    sw t0,4(sp)
    sw t1,8(sp)
    sw t2,12(sp)
    sw t3,16(sp)
    sw t4,20(sp)
    sw t5,24(sp)
    sw t6,28(sp)
    sw a0,32(sp)
    sw a1,36(sp)
    sw a2,40(sp)
    sw a3,44(sp)
    sw a4,48(sp)
    sw a5,52(sp)
    sw a6,56(sp)
    sw a7,60(sp)
    call irq_handler
    lw ra,0(sp)
    lw t0,4(sp)
    lw t1,8(sp)
    lw t2,12(sp)
    lw t3,16(sp)
    lw t4,20(sp)
    lw t5,24(sp)
    lw t6,28(sp)
    lw a0,32(sp)
    lw a1,36(sp)
    lw a2,40(sp)
    lw a3,44(sp)
    lw a4,48(sp)
    lw a5,52(sp)
    lw a6,56(sp)
    lw a7,60(sp)
    addi sp,sp,64
    mret
