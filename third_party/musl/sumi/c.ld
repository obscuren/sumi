/* Linker script for Sumi's C programs (static, non-PIE; rulings 75-L1, 75-L2), passed by xtask
 * (`xtask/src/c.rs`) with `-T`. Sumi's change, not musl's: musl has no linker script.
 *
 * It is `third_party/rust-std-sumi/user-std.ld` (base 0x400000, the thread-local storage
 * template in a `PT_TLS` segment), plus what musl's start needs of a static program:
 *   - the ELF header and the program headers mapped, at the start of the text segment
 *     (`FILEHDR PHDRS`), with a `PT_PHDR` saying where: `_start` gives musl `AT_PHDR`
 *     (`&__ehdr_start + e_phoff`), and musl's `__init_tls` finds `PT_TLS` through it;
 *   - `.init_array` and `.fini_array` kept, with the symbols musl's `__libc_start_init` and
 *     `exit` walk (`__init_array_start` .. `__init_array_end`, and the same for `fini`).
 *
 * Intermediate (owner, 2026-12-09): a dynamic loader (PIE, `ET_DYN`, relocations) replaces
 * this static, fixed-address link before phase 7.6. */
ENTRY(_start)

PHDRS
{
    phdr   PT_PHDR PHDRS;               /* where the program headers are (AT_PHDR) */
    text   PT_LOAD FILEHDR PHDRS FLAGS(5); /* R-X, from file offset 0 */
    rodata PT_LOAD FLAGS(4);            /* R-- */
    data   PT_LOAD FLAGS(6);            /* RW- */
    tls    PT_TLS  FLAGS(4);            /* R-- */
}

SECTIONS
{
    . = 0x400000 + SIZEOF_HEADERS;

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

    .init_array : {
        PROVIDE_HIDDEN(__init_array_start = .);
        KEEP(*(SORT_BY_INIT_PRIORITY(.init_array.*)))
        KEEP(*(.init_array))
        PROVIDE_HIDDEN(__init_array_end = .);
    } :data

    .fini_array : {
        PROVIDE_HIDDEN(__fini_array_start = .);
        KEEP(*(SORT_BY_INIT_PRIORITY(.fini_array.*)))
        KEEP(*(.fini_array))
        PROVIDE_HIDDEN(__fini_array_end = .);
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
