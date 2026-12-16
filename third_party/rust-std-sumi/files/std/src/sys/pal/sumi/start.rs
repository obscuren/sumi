//! The process entry point. The kernel enters `_start` with a 16-byte-aligned stack (the main
//! stack, 8 MiB unless the file asks otherwise, fill-on-touch: invariant M10) and no return
//! address, `Handle(1)` holding the bootstrap message, the program loaded at a random base
//! (invariant M9).

use crate::sys::pal::{EXIT_NO_MEMORY_AT_START, startup, tls};

/// Relocates the program, then calls [`start`]. Clears `rbp` (it ends frame-pointer walks);
/// each `call` gives its callee the ABI's alignment.
///
/// The first thing it does is relocate the program (invariant P6; phase 7.5b Task 3, as
/// `sumi-rt`'s `_start` does): the kernel loaded the image at a base of its choosing and
/// changed no byte of it, so every pointer stored in its data still counts from 0 until
/// [`relocate_or_exit`] has added the base. Both arguments are taken relative to the
/// instruction pointer, which needs no relocation: the image's base (`__ehdr_start`, the
/// file's own header, which `user-std.ld` maps first) and its dynamic table (`_DYNAMIC`). Both
/// are weak, as in `sumi-rt`: a file without them relocates nothing. The stack pointer it is
/// entered with is the main stack's top: kept, in a register the calls preserve, for
/// [`start`] (`std::os::sumi::thread::stack_bounds`).
///
/// # Safety
/// Only the kernel may jump here, once, at process start.
#[cfg(not(test))]
#[unsafe(naked)]
#[unsafe(no_mangle)]
unsafe extern "C" fn _start() -> ! {

    #[cfg(target_arch="aarch64")]
    core::arch::naked_asm!(
        ".weak __ehdr_start",
        ".weak _DYNAMIC",
        "mov x29, xzr",
        "mov x19, sp",
        "adrp x20, __ehdr_start",
        "add x20, x20, :lo12:__ehdr_start",
        "mov x0, x20",
        "adrp x1, _DYNAMIC",
        "add x1, x1, :lo12:_DYNAMIC",
        "bl {relocate}",
        "mov x0, x19",
        "mov x1, x20",
        "bl {start}",
        "brk #0",
        relocate = sym relocate_or_exit,
        start = sym start,
    );
    #[cfg(target_arch="x86_64")]
    core::arch::naked_asm!(
        ".weak __ehdr_start",
        ".weak _DYNAMIC",
        "xor ebp, ebp",
        "mov r12, rsp",
        "and rsp, -16",
        "lea rdi, [rip + __ehdr_start]",
        "lea rsi, [rip + _DYNAMIC]",
        "call {relocate}",
        "mov rdi, r12",
        "call {start}",
        "ud2",
        relocate = sym relocate_or_exit,
        start = sym start,
    )
}

/// Applies the program's relocations to itself (`sumi_elf::reloc::relocate`, with the image's
/// base and its dynamic table), or ends the program with `EXIT_BAD_RELOCATION` (103) if they
/// are not all of the one kind a self-contained file has. A C-ABI function, so that the
/// assembly in `_start` relies on nothing the compiler does not promise (pre-flight A6).
///
/// It runs before relocation, and so must not read a relocated pointer or panic: no
/// `static`, no formatting, no slice, and no call to a function of another crate that is not
/// inlined. `relocate` keeps the same rule and is always inlined; `exit` is one inline system
/// call.
///
/// # Safety
/// Called once, by `_start`, with the image's base and the address of its dynamic table (or
/// 0 for both), before anything else runs.
#[cfg(not(test))]
#[inline(never)]
unsafe extern "C" fn relocate_or_exit(base: usize, dynamic: *const u64) {
    // SAFETY: the caller's contract is `relocate`'s: the running image's own base and dynamic
    // table, its relocated places writable (`user-std.ld` puts them in the writable segments,
    // and the build checks it), nothing else running yet.
    if unsafe { sumi_elf::reloc::relocate(base, dynamic) }.is_err() {
        sumi_sys::exit(sumi_elf::reloc::EXIT_BAD_RELOCATION);
    }
}

/// Takes write away, for good, from the run the program's linker marked read-only after
/// relocation (`PT_GNU_RELRO`: the thread-local template, the relocated constants, the
/// dynamic section, the table of addresses): `sumi_elf::reloc::relro_pages` of the file's
/// own headers, then `vm_protect` (invariant M6; phase 7.7 Task 2, as `sumi-rt`'s
/// `protect_relro_or_exit` does). A file whose run holds no whole page protects nothing. A
/// run the kernel will not protect (its header names pages the program does not have) ends
/// the program with `EXIT_RELRO` (104): it never runs with those constants writable.
#[cfg(not(test))]
fn protect_relro_or_exit() {
    // SAFETY: the linker defines `__ehdr_start` at the program's ELF header, the first byte
    // of its first segment (`user-std.ld`); only its address is taken here.
    unsafe extern "C" {
        static __ehdr_start: u8;
    }
    // SAFETY: the program's file is loaded at `__ehdr_start`, its ELF header and
    // program-header table mapped readable from there (`user-std.ld`).
    if let Some((start, end)) = unsafe { sumi_elf::reloc::relro_pages(&raw const __ehdr_start) }
        && sumi_sys::vm_protect(start as u64, (end - start) as u64).is_err()
    {
        sumi_sys::exit(sumi_elf::reloc::EXIT_RELRO);
    }
}

/// Makes the program's RELRO run read-only (the first thing it does: the program is
/// relocated, and nothing writes the run again), sets up the main thread's thread-local
/// block (before anything can touch a thread-local),
/// notes its stack (`sp` is the stack pointer the kernel entered the program with), reads
/// the start-up message, runs the C `main` rustc generates (which runs `std`'s runtime
/// set-up, the program's `main` and the runtime's clean-up), runs the main thread's
/// thread-local destructors as hermit does, and exits with `main`'s result. Without the
/// memory for either step it exits with [`EXIT_NO_MEMORY_AT_START`]: it never starts without
/// its handles.
#[cfg(not(test))]
extern "C" fn start(sp: u64) -> ! {
    // SAFETY: rustc generates this `main` for the program's binary crate, with this
    // signature; nothing else defines it.
    unsafe extern "C" {
        fn main(argc: isize, argv: *const *const u8) -> i32;
    }
    protect_relro_or_exit();
    // SAFETY: the first thing the process does that touches its thread-locals, on its only
    // thread.
    if unsafe { tls::init_main() }.is_err() {
        sumi_sys::exit(EXIT_NO_MEMORY_AT_START);
    }
    if let Some((low, top)) = tls::main_stack(sp) {
        tls::set_stack(low, top);
    }
    if startup::init().is_err() {
        sumi_sys::exit(EXIT_NO_MEMORY_AT_START);
    }
    // SAFETY: `main` is the C entry rustc generates for the binary; it ignores its arguments
    // here (`sys::init` does nothing with them: the start-up message is read).
    let code = unsafe { main(0, crate::ptr::null()) };
    // SAFETY: the main thread is done with its thread-locals.
    unsafe { crate::sys::thread_local::destructors::run() };
    crate::rt::thread_cleanup();
    crate::sys::stdio::flush_log_lines();
    sumi_sys::exit(i64::from(code))
}
