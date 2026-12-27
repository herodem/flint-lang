/* ESP32-C3 (RISC-V) app without ESP-IDF. ESP-IDF's second-stage bootloader
   (added by espflash) maps the flash segments .rodata (DROM) and .text
   (IROM) through the cache, copies .data into RAM and calls ENTRY with its
   own stack. It needs both flash segments: without code in IROM it stops
   with abort(). DROM and IROM share one MMU table, so the code starts in
   the 64 KB page after the flash data (like esp-hal 1.0). */

MEMORY
{
  irom (RX) : ORIGIN = 0x42000020, LENGTH = 4M - 0x20
  drom (R)  : ORIGIN = 0x3C000020, LENGTH = 4M - 0x20
  dram (RW) : ORIGIN = 0x3FC80000, LENGTH = 313K
}

ENTRY(app_main)

SECTIONS
{
  .rodata_desc : ALIGN(4) { KEEP(*(.rodata_desc .rodata_desc.*)) } > drom
  .rodata : ALIGN(4) { *(.rodata .rodata.* .srodata .srodata.*) } > drom
  .text 0x42000000 + ALIGN(0x20 + SIZEOF(.rodata_desc) + SIZEOF(.rodata) + 16, 0x10000) + 0x20 :
    { *(.text .text.*) } > irom
  .data : ALIGN(4) { *(.data .data.* .sdata .sdata.*) } > dram
  /* The bootloader does not clear .bss (memory that should start as zeros),
     so flint.toml compiles with -fno-zero-initialized-in-bss: zeros are
     stored in .data like any other value. */
  .bss (NOLOAD) : ALIGN(4) { *(.bss .bss.* .sbss .sbss.* COMMON) } > dram
  ASSERT(SIZEOF(.bss) == 0, "something is in .bss, which the bootloader does not clear")
  /DISCARD/ : { *(.comment) *(.note .note.*) *(.eh_frame) *(.riscv.attributes) }
}
