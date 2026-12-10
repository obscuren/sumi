/* Linker script for Sumi's `std` programs (and Fude), xtask passes it with `-T`: position-
 * independent, self-contained files (static-pie: `ET_DYN` with no interpreter), as
 * `user/sumi-rt/user.ld` makes `no_std` programs (phase 7.5b Task 3). The kernel places each at
 * a random base and `std`'s start applies its relocations (`files/std/src/sys/pal/sumi/start.rs`,
 * `sumi_elf::reloc`, invariant P6).
 *
 * No PHDRS: the linker makes the program headers itself (`PT_PHDR`, the `PT_LOAD`s, `PT_TLS`,
 * `PT_DYNAMIC`, `PT_GNU_RELRO`, `PT_GNU_STACK`), so `-z stack-size` works, the dynamic section
 * is found, and the thread-local template is the `PT_TLS` header, which `std` reads from the
 * program's own headers in memory (`files/std/src/sys/pal/sumi/tls.rs`). Addresses count from
 * 0, and the file's own headers are part of the first segment (`__ehdr_start` is the load
 * base).
 *
 * The sections, in the one order `user/sumi-rt/user.ld` and the C programs' script share
 * (pre-flight A5; why each change of permissions starts a page is said there):
 *
 *   R    the headers, the dynamic symbol and relocation tables, the read-only data
 *   R-X  the code
 *   RW-  the thread-local template and what the relocator writes (the RELRO run)
 *   RW-  the data
 *
 * `std`'s start takes write away from the RELRO run once the program is relocated (phase 7.7,
 * invariant M6), so the run is whole pages: it starts on a page boundary and its last section
 * is padded to end on one, as in `user.ld`. A section missing from this list is placed by the
 * linker's own rule; the build checks what came out, the run's two ends included
 * (`xtask/src/pie.rs`).
 */
ENTRY(_start)

SECTIONS
{
    . = SIZEOF_HEADERS;

    .dynsym   : { *(.dynsym) }
    .gnu.hash : { *(.gnu.hash) }
    .hash     : { *(.hash) }
    .dynstr   : { *(.dynstr) }
    .rela.dyn : { *(.rela.dyn) }
    .relr.dyn : { *(.relr.dyn) }
    .rodata   : { *(.rodata .rodata.*) }

    . = ALIGN(4096);
    .text : { *(.text .text.*) }

    . = ALIGN(4096);
    .tdata        : { *(.tdata .tdata.*) }
    .tbss         : {
        *(.tbss .tbss.*)
        *(.tcommon)
    }
    .init_array   : { *(.init_array .init_array.*) }
    .fini_array   : { *(.fini_array .fini_array.*) }
    .data.rel.ro  : { *(.data.rel.ro .data.rel.ro.*) }
    .dynamic      : { *(.dynamic) }
    .got          : { *(.got) }
    .got.plt      : { *(.got.plt) }
    /* The run's last section, padded so that the run ends on a page boundary: the start
     * code makes the run's whole pages read-only, and a run that ended inside a page would
     * keep that page writable. The linker counts an output section of this name as part
     * of the run (and pads no run itself under a SECTIONS script). */
    .bss.rel.ro   : {
        *(.bss.rel.ro .bss.rel.ro.*)
        . = ALIGN(4096);
    }

    .data : { *(.data .data.*) }
    .bss  : {
        *(.bss .bss.*)
        *(COMMON)
    }

    /DISCARD/ : {
        *(.eh_frame*)
        *(.note .note.*)
        *(.comment)
    }
}
