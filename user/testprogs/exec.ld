/* Linker script for the one fixed-address (`ET_EXEC`) program Sumi builds: the test program
 * `exit_zero`, built a second time as `exit_zero_exec` (static, non-PIE, at 0x400000), so the
 * kernel's tests can check that such files still load and run (invariant M9). This is what
 * `user/sumi-rt/user.ld` was before programs became position-independent. */
ENTRY(_start)

PHDRS
{
    text   PT_LOAD FLAGS(5);  /* R-X */
    rodata PT_LOAD FLAGS(4);  /* R-- */
    data   PT_LOAD FLAGS(6);  /* RW- */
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
