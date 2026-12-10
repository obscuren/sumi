/* Linker script for Sumi's C programs, passed by xtask (`xtask/src/c.rs`) with `-T`: position-
 * independent, self-contained files (static-pie: `ET_DYN` with no interpreter), as
 * `user/sumi-rt/user.ld` makes the `no_std` programs and
 * `third_party/rust-std-sumi/user-std.ld` the `std` ones (phase 7.5b Task 4). Sumi's change,
 * not musl's: musl has no linker script. The kernel places each program at a random base and
 * `sumi-posix`'s `_start` applies its relocations before any other code runs
 * (`user-std/sumi-posix/src/start.rs`, `sumi_elf::reloc`, invariant P6).
 *
 * No PHDRS: the linker makes the program headers itself (`PT_PHDR`, the `PT_LOAD`s, `PT_TLS`,
 * `PT_DYNAMIC`, `PT_GNU_RELRO`, `PT_GNU_STACK`). Addresses count from 0 and the file's own
 * headers are part of the first segment, so `__ehdr_start` is the load base: `_start` gives
 * musl `AT_PHDR` (`__ehdr_start + e_phoff`), and musl's `static_init_tls` finds the base through
 * `PT_DYNAMIC` and `_DYNAMIC` and `PT_TLS` through the headers. (Rulings 75-L1, the fixed-address
 * link, and 75-L2, a script that mapped the headers by hand, are gone.)
 *
 * The sections, in the one order the three scripts share (pre-flight A5; why each change of
 * permissions starts a page is said in `user.ld`):
 *
 *   R    the headers, the dynamic symbol and relocation tables, the read-only data
 *   R-X  the code
 *   RW-  the thread-local template, the constructor tables and what the relocator writes
 *        (the RELRO run)
 *   RW-  the data
 *
 * What musl's start needs of a static program beyond that: `.init_array` and `.fini_array`
 * kept (`KEEP`: the link drops unused sections) with the symbols musl's `__libc_start_init` and
 * `exit` walk (`__init_array_start` .. `__init_array_end`, and the same for `fini`).
 *
 * `sumi-posix`'s start takes write away from the RELRO run once the program is relocated
 * (phase 7.7, invariant M6), so the run is whole pages: it starts on a page boundary and its
 * last section is padded to end on one, as in `user.ld`. A section missing from this list is
 * placed by the linker's own rule; the build checks what came out, the run's two ends
 * included (`xtask/src/pie.rs`).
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
    .init_array   : {
        PROVIDE_HIDDEN(__init_array_start = .);
        KEEP(*(SORT_BY_INIT_PRIORITY(.init_array.*)))
        KEEP(*(.init_array))
        PROVIDE_HIDDEN(__init_array_end = .);
    }
    .fini_array   : {
        PROVIDE_HIDDEN(__fini_array_start = .);
        KEEP(*(SORT_BY_INIT_PRIORITY(.fini_array.*)))
        KEEP(*(.fini_array))
        PROVIDE_HIDDEN(__fini_array_end = .);
    }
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
