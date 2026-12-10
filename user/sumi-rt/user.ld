/* Linker script for Sumi's `no_std` programs: position-independent, self-contained files
 * (static-pie: `ET_DYN` with no interpreter). The kernel places each at a random base and the
 * program's own start code applies its relocations (`sumi_elf::reloc`, invariant P6).
 *
 * No PHDRS: the linker makes the program headers itself (`PT_PHDR`, the `PT_LOAD`s,
 * `PT_DYNAMIC`, `PT_GNU_RELRO`, `PT_GNU_STACK`), so `-z stack-size` works and the dynamic
 * section is found. Addresses count from 0, and the file's own headers are part of the first
 * segment (`__ehdr_start` is the load base).
 *
 * Every section is named, in one order that `third_party/rust-std-sumi/user-std.ld` and the C
 * programs' script share (pre-flight A5). Under a SECTIONS script the linker adds no padding
 * between segments, and the loader refuses two segments that share a page, so each change of
 * permissions starts a new page here:
 *
 *   R    the headers, the dynamic symbol and relocation tables, the read-only data
 *   R-X  the code
 *   RW-  what the relocator writes and nothing writes afterwards (the RELRO run: the
 *        linker requires its sections to be next to each other, and gives them a segment
 *        of their own)
 *   RW-  the data
 *
 * Nothing relocated lies in a read-only segment (`-z text` is the link's default: it refuses
 * a relocation there). Once the program has relocated itself its start code takes write away
 * from the RELRO run for good (`sumi_elf::reloc::relro_pages`, `vm_protect`: invariant M6;
 * phase 7.7). It protects whole pages, so the run starts on a page boundary and its last
 * section is padded to end on one (`.bss.rel.ro` below). A section missing from this list is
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
    .tbss         : { *(.tbss .tbss.*) }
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
