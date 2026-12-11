/* Linker script for Sumi's static start file, `crt1-static.o` (phase 7.8 Task 11; spec §5.8,
 * ruling 78-D6), passed by xtask (`xtask/src/tcc.rs`, `static_start`) with `-T` to a
 * relocatable link (`-r`) of `sumi-posix`'s static library, `libsumi_posix.a`. Sumi's change,
 * not musl's: what `tcc -static` links in place of musl's `crt1.o` (TCC patch 5).
 *
 * The link keeps what `_start` and musl's system-call hook (`__sumi_syscall`) reach (with
 * `--gc-sections`), and this script merges the sections by name into one of each kind, so
 * that the object is one `.text`, one `.rodata` and so on:
 *
 * - TCC makes one output section per input section name, so the thousands of
 *   `.text.<function>` sections of a Rust library would each become a section of every
 *   static program;
 * - TCC sets `__init_array_start` and `__init_array_end` around the section named
 *   `.init_array` alone: priority sections (`.init_array.NNNNN`) would fall outside them
 *   (ruling 78-B6), so they are merged into it here, in priority order, before the plain one,
 *   as `c.ld` does;
 * - `.data.rel.ro` stays a section of its own: TCC files it as plain data, writable (spec
 *   §5.8: a static TCC program's library `.data.rel.ro` is not protected).
 *
 * No unwind tables: Sumi's programs abort on a panic, and the C programs' script drops
 * `.eh_frame` as well. The relocations stay (`-r`); TCC applies them at its link, where the
 * file's addresses are fixed (TCC patch 4).
 */
/* A fixed-address file has no dynamic table: `_start` and musl's `static_init_tls` take
 * `_DYNAMIC` as a weak reference, and a null one relocates nothing. TCC would give an
 * undefined weak reference a PLT entry in a static link (`build_got_entries`), so the address
 * `_start` handed the relocator would be code; defined here as 0, absolute, it is no
 * reference at all. (`__ehdr_start`, the other weak one, TCC defines: patch 6.) */
_DYNAMIC = 0;

SECTIONS
{
    .text         : { *(.text .text.*) }
    .rodata       : { *(.rodata .rodata.*) }
    .data.rel.ro  : { *(.data.rel.ro .data.rel.ro.*) }
    .data         : { *(.data .data.*) }
    .bss          : { *(.bss .bss.*) }
    .tdata        : { *(.tdata .tdata.*) }
    .tbss         : { *(.tbss .tbss.*) }
    .init_array   : {
        KEEP(*(SORT_BY_INIT_PRIORITY(.init_array.*)))
        KEEP(*(.init_array))
    }
    .fini_array   : {
        KEEP(*(SORT_BY_INIT_PRIORITY(.fini_array.*)))
        KEEP(*(.fini_array))
    }
    /DISCARD/     : { *(.eh_frame) }
}
