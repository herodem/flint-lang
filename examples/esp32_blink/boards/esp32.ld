/* ESP32 (Xtensa) app without ESP-IDF. ESP-IDF's second-stage bootloader
   (added by espflash) copies .text and .data into RAM, maps .rodata from
   flash and calls ENTRY with its own stack. Addresses as in esp-hal 1.0. */

MEMORY
{
  iram (RX) : ORIGIN = 0x40080400, LENGTH = 128K - 0x400
  dram (RW) : ORIGIN = 0x3FFB0000, LENGTH = 176K
  drom (R)  : ORIGIN = 0x3F400020, LENGTH = 4M - 0x20
}

ENTRY(app_main)

SECTIONS
{
  .rodata_desc : ALIGN(4) { KEEP(*(.rodata_desc .rodata_desc.*)) } > drom
  .rodata : ALIGN(4) { *(.rodata .rodata.* .srodata .srodata.*) } > drom
  .text : ALIGN(4) { *(.literal .literal.* .text .text.*) } > iram
  .data : ALIGN(4) { *(.data .data.* .sdata .sdata.*) } > dram
  /* The bootloader does not clear .bss (memory that should start as zeros),
     so flint.toml compiles with -fno-zero-initialized-in-bss: zeros are
     stored in .data like any other value. */
  .bss (NOLOAD) : ALIGN(4) { *(.bss .bss.* .sbss .sbss.* COMMON) } > dram
  ASSERT(SIZEOF(.bss) == 0, "something is in .bss, which the bootloader does not clear")
  /DISCARD/ : { *(.comment) *(.note .note.*) *(.eh_frame) *(.xt.prop .xt.prop.* .xt.lit .xt.lit.*) }
}
