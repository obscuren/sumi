/* Linker script for Sumi's `std` programs (static, non-PIE), xtask passes it with `-T`. As
 * `user/sumi-rt/user.ld` (base 0x400000), plus the thread-local storage template: `.tdata`
 * (initialised) and `.tbss` (zeroed) in a `PT_TLS` segment, and the symbols the PAL lays out
 * each thread's static TLS block from (`files/std/src/sys/pal/sumi/tls.rs`):
 *   __tdata_start, __tdata_end  the bytes to copy;
 *   __tbss_end                  the end of the template (its size is __tbss_end - __tdata_start);
 *   __tls_align                 its alignment (an absolute symbol: its address is the value). */
ENTRY(_start)

PHDRS
{
    text   PT_LOAD FLAGS(5);  /* R-X */
    rodata PT_LOAD FLAGS(4);  /* R-- */
    data   PT_LOAD FLAGS(6);  /* RW- */
    tls    PT_TLS  FLAGS(4);  /* R-- */
}

SECTIONS
{
    . = 0x400000;

    .text : {
        *(.text .text.*)
    } :text

    . = ALIGN(4096);
    .rodata : {
        *(.rodata .rodata.*)
    } :rodata

    . = ALIGN(4096);
    .data : {
        *(.data .data.*)
        *(.got .got.*)
    } :data

    .tdata : {
        __tdata_start = .;
        *(.tdata .tdata.*)
        __tdata_end = .;
    } :data :tls

    .tbss : {
        *(.tbss .tbss.*)
        *(.tcommon)
        __tbss_end = .;
    } :data :tls

    __tls_align = MAX(ALIGNOF(.tdata), ALIGNOF(.tbss));

    .bss : {
        *(.bss .bss.*)
        *(COMMON)
    } :data

    /DISCARD/ : {
        *(.eh_frame*)
        *(.note .note.*)
        *(.comment)
    }
}
