/* ESP32-C3 (RISC-V) app without ESP-IDF. ESP-IDF's second-stage bootloader
   (added by espflash) copies .text and .data into RAM, maps .rodata from
   flash and calls ENTRY with its own stack.
   On the C3, instruction RAM 0x40380000 and data RAM 0x3FC80000 are the
   same memory, so the data starts 64 KB further on (code gets the first 64 KB).
   Addresses as in esp-hal 1.0. */

MEMORY
{
  iram (RX) : ORIGIN = 0x40380000, LENGTH = 64K
  dram (RW) : ORIGIN = 0x3FC90000, LENGTH = 313K - 64K
  drom (R)  : ORIGIN = 0x3C000020, LENGTH = 4M - 0x20
}

ENTRY(app_main)

SECTIONS
{
  .rodata_desc : ALIGN(4) { KEEP(*(.rodata_desc .rodata_desc.*)) } > drom
  .rodata : ALIGN(4) { *(.rodata .rodata.* .srodata .srodata.*) } > drom
  .text : ALIGN(4) { *(.text .text.*) } > iram
  .data : ALIGN(4) { *(.data .data.* .sdata .sdata.*) } > dram
  /* The bootloader does not clear .bss (memory that should start as zeros),
     so flint.toml compiles with -fno-zero-initialized-in-bss: zeros are
     stored in .data like any other value. */
  .bss (NOLOAD) : ALIGN(4) { *(.bss .bss.* .sbss .sbss.* COMMON) } > dram
  ASSERT(SIZEOF(.bss) == 0, "something is in .bss, which the bootloader does not clear")
  /DISCARD/ : { *(.comment) *(.note .note.*) *(.eh_frame) *(.riscv.attributes) }
}
