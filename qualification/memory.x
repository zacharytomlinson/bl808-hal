OUTPUT_ARCH(riscv)
ENTRY(_start)
MEMORY {
    XIP (rx) : ORIGIN = 0x58000000, LENGTH = 0xd000
    OCRAM (rw) : ORIGIN = 0x22020000, LENGTH = 64K
    RAMCODE (rx) : ORIGIN = 0x22038000, LENGTH = 4K
}
SECTIONS {
    .text : { KEEP(*(.init)) *(.text .text.*) } > XIP
    .rodata : { *(.rodata .rodata.* .srodata .srodata.*) } > XIP
    .data : ALIGN(8) {
        __data = .; *(.data .data.*)
        PROVIDE(__global_pointer$ = . + 0x800);
        *(.sdata .sdata.*)
        . = ALIGN(4); __edata = .;
    } > OCRAM AT> XIP
    __ldata = LOADADDR(.data);
    .bss (NOLOAD) : ALIGN(8) {
        __bss = .; *(.sbss .sbss.* .bss .bss.* COMMON)
        . = ALIGN(4); __ebss = .;
    } > OCRAM
    .flash_ram : ALIGN(64) {
        __flash_ram = .; KEEP(*(.bl808.flash.ram.vector))
        KEEP(*(.bl808.flash.ram)) . = ALIGN(4); __flash_ram_end = .;
    } > RAMCODE AT> XIP
    __flash_lma = LOADADDR(.flash_ram);
    __top = ORIGIN(OCRAM) + LENGTH(OCRAM);
    ASSERT(__ebss + 16384 <= __top, "qualification stacks")
    /DISCARD/ : { *(.eh_frame* .comment) }
}
