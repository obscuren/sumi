//! `libc.so`'s start (phase 7.7 Task 6; the feature `dso`): `_dlstart`, the first code of a
//! dynamic C program's process.
//!
//! A dynamic C program holds neither musl nor this library. Both are in `libc.so`, which is
//! also musl's run-time linker: the kernel maps it beside the program, at a random base of
//! its own, and enters it instead of the program (invariant M9), with the stack pointer at
//! the main stack's top and nothing on it, `rsi` the address of the program's ELF header in
//! memory and `rdx` the program's entry point. No auxiliary vector exists: Sumi's kernel
//! knows nothing of one.
//!
//! musl's own first stage (`ldso/dlstart.c`) expects Linux's stack and is not built. This is
//! Sumi's, and it does three things before musl's unchanged second stage (`__dls2`,
//! `ldso/dynlink.c`) takes over:
//!
//! 1. **Relocates `libc.so` itself** ([`relocate_or_exit`]): the relative relocations only
//!    (`sumi_elf::reloc::relocate_relative`). The few others, against the symbols a program
//!    may replace (musl's `dynamic.list`: `environ`, `malloc`, …), are musl's second stage's,
//!    which skips the relative ones for the linker itself, so none is applied twice. The
//!    build checks that every other relocation names a symbol of that list
//!    (`libc_so_binds_inside`), so nothing here or in musl's second stage reaches through an
//!    address not yet filled in.
//! 2. **Does what a static program's `_start` does** ([`dl_start`], [`begin`]): the
//!    bootstrap message, descriptors 0–2, the working directory, the process's Linux state.
//!    The bootstrap message is read here: the program's own start file (musl's `Scrt1.o`)
//!    never asks for it.
//! 3. **Builds the vector Linux's kernel would have put on the stack**, for the program
//!    ([`Dynamic`]): `AT_PHDR` is the program's header table, `AT_BASE` is `libc.so`,
//!    `AT_ENTRY` the program's entry. It is built on the heap; `_dlstart`'s assembly then
//!    copies its words **onto the main stack** (pre-flight A2), as high as they go with
//!    `argc` on a 16-byte boundary ([`crate::start::stack_place`]), and calls
//!    `__dls2(base, sp)` from there. musl's linker ends with a jump to the program's entry
//!    with the stack pointer at `argc`, so everything the linker pushed lies below the
//!    vector and no frame of this library is live when the words are copied. The strings
//!    stay on the heap.
//!
//! What it does **not** do: protect a RELRO run. `libc.so`'s own is still written by musl's
//! second and third stage, and musl's third stage then makes it, and the program's,
//! read-only itself (`mprotect`, which is the kernel's `vm_protect` there: `calls.rs`). A
//! refusal ends the start (musl's exit code 127).
//!
//! **`libc.so` run as a command** (`/sys/lib/libc.so`): the kernel starts it as any program,
//! with `rsi` 0. musl's linker would then load the program its arguments name; on Sumi
//! code is loaded by the kernel only, so it says `libc.so: run a program, not the library`
//! on descriptor 2 (or in the log, for a process with a log and no descriptor 2) and exits
//! with 126 (pre-flight A10).

use core::arch::naked_asm;

use crate::calls::Os;
use crate::start::Dynamic;
use crate::start::entry::begin;

/// The exit code of `libc.so` started as a program: found, and not something to run.
const EXIT_NOT_A_PROGRAM: i64 = 126;
/// What it says first.
const NOT_A_PROGRAM: &str = "libc.so: run a program, not the library";

unsafe extern "C" {
    /// musl's second linker stage (`ldso/dynlink.c`, built unchanged): relocates `libc.so`
    /// against its own symbols, sets up the thread pointer, loads what the program needs,
    /// relocates it and jumps to its entry with the stack pointer at `sp`. Never returns.
    /// `base` is where `libc.so` is loaded; `sp` points at `argc`.
    fn __dls2(base: *mut u8, sp: *mut usize);
}

/// The vector's words, as [`dl_start`] hands them to `_dlstart`'s assembly: two words, so
/// the C ABI returns them in `rax` and `rdx`.
#[repr(C)]
struct Words {
    /// The first word (`argc`).
    at: *const usize,
    /// How many words.
    count: usize,
}

/// `libc.so`'s entry point. The kernel enters it with the stack pointer at the main stack's
/// top (page aligned, nothing on it), `rsi` the address of the program's ELF header and
/// `rdx` the program's entry point; every other register is 0.
///
/// `r12`–`r14` (which calls preserve) keep the two and `libc.so`'s own base, taken relative
/// to the instruction pointer (`__ehdr_start`: the linker's default layout puts the file's
/// header first in the first segment), across the two calls. Then the words [`dl_start`]
/// returned go onto the stack (`rep movsq`, upwards from the new stack pointer) and musl's
/// second stage is called on them.
///
/// # Safety
/// Only the kernel may jump here, once, at process start.
#[unsafe(naked)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn _dlstart() -> ! {
    #[cfg(target_arch = "aarch64")]
    naked_asm!(
        ".hidden __ehdr_start", ".hidden _DYNAMIC",
        "mov x29, xzr",
        "mov x19, x1", "mov x20, x2",
        "adrp x21, __ehdr_start", "add x21, x21, :lo12:__ehdr_start",
        "mov x0, x21", "adrp x1, _DYNAMIC", "add x1, x1, :lo12:_DYNAMIC",
        "bl {relocate}",
        "mov x0, x21", "mov x1, x19", "mov x2, x20", "bl {start}",
        // AAPCS64 returns Words in x0 and x1. Round the new stack down.
        "add x2, x1, #1", "and x2, x2, #-2", "sub sp, sp, x2, lsl #3",
        "mov x2, sp", "cbz x1, 3f",
        "2:", "ldr x3, [x0], #8", "str x3, [x2], #8",
        "subs x1, x1, #1", "b.ne 2b",
        "3:", "mov x0, x21", "mov x1, sp", "bl {dls2}", "brk #0",
        relocate=sym relocate_or_exit, start=sym dl_start, dls2=sym __dls2,
    );
    #[cfg(target_arch = "x86_64")]
    naked_asm!(
        ".hidden __ehdr_start",
        ".hidden _DYNAMIC",
        "xor ebp, ebp",
        "and rsp, -16",
        "mov r12, rsi",
        "mov r13, rdx",
        "lea r14, [rip + __ehdr_start]",
        "mov rdi, r14",
        "lea rsi, [rip + _DYNAMIC]",
        "call {relocate}",
        "mov rdi, r14",
        "mov rsi, r12",
        "mov rdx, r13",
        "call {start}",
        // `rax`: the words; `rdx`: how many. Make room for them at the stack's top, `argc`
        // on a 16-byte boundary, and copy them there.
        "mov rsi, rax",
        "mov rcx, rdx",
        "shl rdx, 3",
        "sub rsp, rdx",
        "and rsp, -16",
        "mov rdi, rsp",
        "cld",
        "rep movsq",
        // `__dls2(base, sp)`: the stack pointer is at `argc`, aligned as the ABI wants it
        // before a call.
        "mov rdi, r14",
        "mov rsi, rsp",
        "call {dls2}",
        "ud2",
        relocate = sym relocate_or_exit,
        start = sym dl_start,
        dls2 = sym __dls2,
    )
}

/// Applies `libc.so`'s relative relocations to itself (`sumi_elf::reloc::relocate_relative`,
/// with its base and its dynamic table), or ends the process with `EXIT_BAD_RELOCATION`
/// (103) if its tables are malformed. The relocations against symbols are left for musl's
/// second stage.
///
/// It runs before relocation, and so must not read a relocated pointer or panic: no
/// `static`, no formatting, no slice, and no call to a function of another crate that is not
/// inlined. `relocate_relative` keeps the same rule and is always inlined; `exit` is one
/// inline system call.
///
/// # Safety
/// Called once, by `_dlstart`, with `libc.so`'s base and the address of its dynamic table,
/// before any other code of the process runs.
#[inline(never)]
unsafe extern "C" fn relocate_or_exit(base: usize, dynamic: *const u64) {
    // SAFETY: the caller's contract is `relocate_relative`'s: the running image's own base
    // and dynamic table, its relocated places writable (the linker puts them in the
    // writable segments: `-z text`, and the build checks there is no `DT_TEXTREL`), nothing
    // else running yet.
    if unsafe { sumi_elf::reloc::relocate_relative(base, dynamic) }.is_err() {
        sumi_rt::exit(sumi_elf::reloc::EXIT_BAD_RELOCATION);
    }
}

/// Everything between relocation and musl's linker: the process's start ([`begin`]) and the
/// vector for the program whose ELF header is in memory at `ehdr` and whose entry point is
/// `entry`, with `libc.so` at `base`. The words are on the heap; `_dlstart` copies them.
///
/// `ehdr` 0, or no ELF header there: `libc.so` was started as a program. It says so and
/// exits with 126, after the descriptors are there to say it on.
extern "C" fn dl_start(base: usize, ehdr: usize, entry: usize) -> Words {
    let (at, count) = begin(|posix, log| {
        // SAFETY: a non-zero `ehdr` is the kernel's word that the program's ELF header (64
        // bytes) is mapped there, readable, in a segment of the program it loaded.
        let header =
            (ehdr != 0).then(|| unsafe { core::slice::from_raw_parts(ehdr as *const u8, 64) });
        let (uid, gid) = posix.os_mut().identity();
        match header.and_then(|h| Dynamic::of_program(h, ehdr, base, entry, uid, gid)) {
            Some(dynamic) => {
                // What the kernel mapped without write, for `mprotect` (invariant P10):
                // the program's code and constants, and `libc.so`'s. (Their RELRO runs
                // are lowered by musl's linker, through `mprotect`, which notes them.)
                // SAFETY: the kernel loaded the program at `ehdr` (checked just above to
                // hold an ELF header) and `libc.so` at `base` (`_dlstart` took it from
                // `__ehdr_start`), each with its headers first in its first segment.
                unsafe {
                    crate::start::entry::note_image(posix, ehdr as *const u8);
                    crate::start::entry::note_image(posix, base as *const u8);
                }
                (None, Some(dynamic))
            }
            None => {
                if posix.fds().get(2).is_some() {
                    posix.say(&alloc::format!("{NOT_A_PROGRAM}\n"));
                } else if let Some(log) = log {
                    let _ = sumi_rt::debug_write(log, NOT_A_PROGRAM);
                }
                sumi_rt::exit(EXIT_NOT_A_PROGRAM)
            }
        }
    });
    Words { at, count }
}
