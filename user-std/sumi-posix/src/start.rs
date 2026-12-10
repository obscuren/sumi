//! The C start file (consoles spec §18.2; Review Focus 1; phase 7.5b Task 4).
//!
//! `_start` (on Sumi) first relocates the program (invariant P6: the kernel placed the image at a
//! random base and changed no byte of it; `relocate_or_exit` adds the base to every pointer the
//! data holds, `sumi_elf::reloc`, before any other code runs), then takes write away from the
//! run the linker marked read-only after relocation (invariant M6, phase 7.7:
//! `sumi_rt::protect_relro_or_exit`, exit 104 if the kernel refuses). It then reads the bootstrap and the
//! start-up message (`sumi_rt::bootstrap`), opens descriptors 0–2 from `fd:0`–`fd:2` (streams; or
//! `fd:N:file`, a file connection), keeps the job connection (`tty:job` if the starter gave one, as
//! `logind` does a login shell, else `tty`; for a C program's Rust library: [`crate::tty`]), marks
//! the descriptors the start-up message says are the console's terminals when it has one (phase
//! 7.5b spec §5.1, invariant P7: a mark without the connection is no terminal), and builds what
//! Linux's kernel would have put on the stack ([`Vector`]): `argc`, the arguments, a null, the
//! environment, a null, and the auxiliary vector:
//!
//! - `AT_PHDR`, `AT_PHENT`, `AT_PHNUM`: the program headers, `__ehdr_start + e_phoff` at run
//!   time (the linker script puts the ELF header and the program headers first in the image,
//!   so `__ehdr_start` is the load base: `c.ld`). musl's `static_init_tls` finds the base
//!   through `PT_DYNAMIC` and `_DYNAMIC` and `PT_TLS` through the headers before `main`.
//! - `AT_PAGESZ` 4096, `AT_RANDOM` (16 bytes from `random_get`, musl's stack-protector seed),
//!   `AT_NULL`. No `AT_SYSINFO_EHDR`: Sumi has no vDSO, and musl (built with `VDSO_USEFUL`)
//!   would look for one if it were there.
//!
//! The vector lives on the heap (a start-up message may be large): musl only reads it through
//! `argv`. The program runs on the kernel's main stack, 8 MiB that fills in on touch with an
//! unmapped guard page below it (invariant M10; the 1 MiB stack of its own of ruling 75-L15
//! is gone): `_start` calls musl's `__libc_start_main(main, argc, argv, …)` on it, which never
//! returns. Nothing here runs musl code before `__init_tls` sets the thread pointer (`errno`
//! lives behind it).

use alloc::vec::Vec;

pub const AT_NULL: usize = 0;
pub const AT_PHDR: usize = 3;
pub const AT_PHENT: usize = 4;
pub const AT_PHNUM: usize = 5;
pub const AT_PAGESZ: usize = 6;
pub const AT_RANDOM: usize = 25;
/// The vDSO's address: never given (see the module docs).
pub const AT_SYSINFO_EHDR: usize = 33;

/// Where the program headers are, for the auxiliary vector.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Headers {
    /// Their address (`AT_PHDR`).
    pub phdr: usize,
    /// The size of one (`AT_PHENT`).
    pub phent: usize,
    /// How many (`AT_PHNUM`).
    pub phnum: usize,
}

impl Headers {
    /// The program headers of the ELF image whose ELF header is `ehdr` (at least its 64
    /// bytes), mapped at `base`: `e_phoff`, `e_phentsize` and `e_phnum` from the header.
    /// `None` if `ehdr` is short or not an ELF header.
    pub fn from_elf(ehdr: &[u8], base: usize) -> Option<Headers> {
        if ehdr.len() < 64 || ehdr[..4] != *b"\x7fELF" {
            return None;
        }
        let phoff = u64::from_le_bytes(ehdr[32..40].try_into().ok()?);
        let phent = u16::from_le_bytes(ehdr[54..56].try_into().ok()?);
        let phnum = u16::from_le_bytes(ehdr[56..58].try_into().ok()?);
        Some(Headers {
            phdr: base.checked_add(usize::try_from(phoff).ok()?)?,
            phent: usize::from(phent),
            phnum: usize::from(phnum),
        })
    }
}

/// What `__libc_start_main` reads through `argv`: the words (`argc`, pointers, the auxiliary
/// pairs) and the bytes they point at (the strings, the random bytes). Both stay where they
/// are while it lives, moved or not (a `Vec`'s buffer does not move with it).
pub struct Vector {
    words: Vec<usize>,
    /// The NUL-terminated arguments, then the `KEY=VALUE` strings, then 16 random bytes. Never
    /// read here: the words point into it, and it is owned only so that it lives as long as
    /// they do (`_start` forgets the whole vector).
    #[expect(dead_code, reason = "owned for the words that point into it")]
    strings: Vec<u8>,
}

impl Vector {
    /// The vector for the arguments `args` (the program's name first), the environment
    /// `env`, the random bytes `random`, and the program headers `headers` (none: no
    /// `AT_PHDR`).
    pub fn build(
        args: &[&[u8]],
        env: &[(&[u8], &[u8])],
        random: [u8; 16],
        headers: Option<Headers>,
    ) -> Vector {
        // The strings first, all of them, so the buffer never moves once pointed into.
        let size = args.iter().map(|a| a.len() + 1).sum::<usize>()
            + env
                .iter()
                .map(|(k, v)| k.len() + v.len() + 2)
                .sum::<usize>()
            + random.len();
        let mut strings = Vec::with_capacity(size);
        let mut offsets = Vec::with_capacity(args.len() + env.len());
        for arg in args {
            offsets.push(strings.len());
            strings.extend_from_slice(arg);
            strings.push(0);
        }
        for (k, v) in env {
            offsets.push(strings.len());
            strings.extend_from_slice(k);
            strings.push(b'=');
            strings.extend_from_slice(v);
            strings.push(0);
        }
        let random_at = strings.len();
        strings.extend_from_slice(&random);
        let base = strings.as_ptr() as usize;

        let mut aux = Vec::with_capacity(5);
        if let Some(h) = headers {
            aux.extend([(AT_PHDR, h.phdr), (AT_PHENT, h.phent), (AT_PHNUM, h.phnum)]);
        }
        aux.extend([
            (AT_PAGESZ, 4096),
            (AT_RANDOM, base + random_at),
            (AT_NULL, 0),
        ]);

        let mut words = Vec::with_capacity(3 + offsets.len() + 2 * aux.len());
        words.push(args.len());
        words.extend(offsets[..args.len()].iter().map(|o| base + o));
        words.push(0);
        words.extend(offsets[args.len()..].iter().map(|o| base + o));
        words.push(0);
        for (kind, value) in aux {
            words.extend([kind, value]);
        }
        Vector { words, strings }
    }

    /// The words: `argc`, the argument pointers, 0, the environment pointers, 0, the
    /// auxiliary pairs.
    pub fn words(&self) -> &[usize] {
        &self.words
    }

    /// Where the words start (at `argc`): what `_start` hands on.
    pub fn argv(&self) -> *const usize {
        self.words.as_ptr()
    }
}

#[cfg(target_os = "sumi")]
mod entry {
    use alloc::format;
    use core::arch::naked_asm;
    use core::ffi::{c_char, c_int};

    use super::{Headers, Vector};
    use crate::calls::Posix;
    use crate::fd::{End, Fd, File, Table};
    use crate::sys::{self, Sumi};

    /// The exit code of a C program whose `__libc_start_main` returned, which it never does
    /// (it ends with `exit(main(…))`): `main` was not run to its end. 102, the code of a
    /// start that failed before `main`, as a `std` program's that had no memory for its
    /// start-up message (`EXIT_NO_MEMORY_AT_START` there).
    const EXIT_START_RETURNED: i64 = 102;

    type Main = unsafe extern "C" fn(c_int, *mut *mut c_char, *mut *mut c_char) -> c_int;

    unsafe extern "C" {
        /// The ELF header, the first thing in the image (`c.ld`): the load base.
        static __ehdr_start: [u8; 64];
        /// The C program's `main`.
        fn main(argc: c_int, argv: *mut *mut c_char, envp: *mut *mut c_char) -> c_int;
        /// musl's start (`src/env/__libc_start_main.c`): reads the environment and the
        /// auxiliary vector after `argv`, sets up thread-local storage, runs the
        /// constructors, then `exit(main(argc, argv, envp))`.
        fn __libc_start_main(
            main: Main,
            argc: c_int,
            argv: *mut *mut c_char,
            init: usize,
            fini: usize,
            ldso: usize,
        ) -> c_int;
    }

    /// The entry point. The kernel enters it with a 16-byte-aligned stack (the main stack) and
    /// no return address; clearing `rbp` ends frame-pointer walks, and each `call` gives its
    /// callee the ABI's alignment.
    ///
    /// The first thing it does is relocate the program (invariant P6), as `sumi-rt`'s and
    /// `std`'s `_start` do: the kernel loaded the image at a base of its choosing, so every
    /// pointer stored in its data still counts from 0 until [`relocate_or_exit`] has added the
    /// base. Both arguments are taken relative to the instruction pointer, which needs no
    /// relocation: the image's base (`__ehdr_start`) and its dynamic table (`_DYNAMIC`). Both
    /// are weak: a file without them relocates nothing.
    ///
    /// # Safety
    /// Only the kernel may jump here, once, at process start.
    #[unsafe(naked)]
    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn _start() -> ! {
        naked_asm!(
            ".weak __ehdr_start",
            ".weak _DYNAMIC",
            "xor ebp, ebp",
            "and rsp, -16",
            "lea rdi, [rip + __ehdr_start]",
            "lea rsi, [rip + _DYNAMIC]",
            "call {relocate}",
            "call {start}",
            "ud2",
            relocate = sym relocate_or_exit,
            start = sym start,
        )
    }

    /// Applies the program's relocations to itself (`sumi_elf::reloc::relocate`, with the
    /// image's base and its dynamic table), or ends the program with `EXIT_BAD_RELOCATION`
    /// (103) if they are not all of the one kind a self-contained file has. A C-ABI function,
    /// so that the assembly in `_start` relies on nothing the compiler does not promise
    /// (pre-flight A6).
    ///
    /// It runs before relocation, and so must not read a relocated pointer or panic: no
    /// `static`, no formatting, no slice, and no call to a function of another crate that is
    /// not inlined (such a call goes through the table of addresses, which is not relocated
    /// yet). `relocate` keeps the same rule and is always inlined; `exit` is one inline
    /// system call.
    ///
    /// # Safety
    /// Called once, by `_start`, with the image's base and the address of its dynamic table (or
    /// null, and then any base), before any other code of the program runs.
    #[inline(never)]
    unsafe extern "C" fn relocate_or_exit(base: usize, dynamic: *const u64) {
        // SAFETY: the caller's contract is `relocate`'s: the running image's own base and
        // dynamic table, its relocated places writable (`c.ld` puts them in the writable
        // segment, and the build checks it), nothing else running yet.
        if unsafe { sumi_elf::reloc::relocate(base, dynamic) }.is_err() {
            sumi_rt::exit(sumi_elf::reloc::EXIT_BAD_RELOCATION);
        }
    }

    /// Descriptor `n` (0–2) from the start-up handles: the stream `fd:N`, or the file
    /// connection `fd:N:file`; stdin is read, stdout and stderr written.
    fn standard(boot: &mut sumi_rt::Bootstrap, n: usize) -> Option<Fd> {
        let reads = n == 0;
        if let Some(h) = boot.take(&format!("fd:{n}")) {
            let end = if reads { End::Reader } else { End::Writer };
            return Some(Fd::Stream(h, end));
        }
        boot.take(&format!("fd:{n}:file")).map(|conn| {
            Fd::File(File {
                conn,
                offset: 0,
                readable: reads,
                writable: !reads,
                append: false,
                dir: false,
            })
        })
    }

    extern "C" fn start() -> ! {
        // The program is relocated: nothing writes its RELRO run again (the thread-local
        // template, the constructor tables, the relocated constants, the dynamic section,
        // the table of addresses), so it loses write for good before any other code runs
        // (invariant M6; exit 104 if the kernel refuses).
        // SAFETY: `c.ld` puts the ELF header and the program headers first in the image, at
        // `__ehdr_start`, the load base, and `relocate_or_exit` has run.
        unsafe { sumi_rt::protect_relro_or_exit(core::ptr::addr_of!(__ehdr_start).cast()) };
        let mut boot = sumi_rt::bootstrap();
        // Where a panic in this library is reported, if the process has a log.
        let _ = boot.take("debug_log");
        let ns = boot.take("ns");
        let tty = boot.take("tty:job").or_else(|| boot.take("tty"));
        let ctl = boot.take("ctl");
        let mut fds = Table::new();
        for n in 0..3 {
            if let Some(fd) = standard(&mut boot, n) {
                // An empty table has room for three.
                let _ = fds.insert_at(n as i32, fd);
            }
        }
        let startup = boot.startup();
        if tty.is_some() {
            for n in 0..3 {
                if startup.terminal & (1 << n) != 0 {
                    fds.mark_terminal(n);
                }
            }
        }
        let trace = startup
            .env
            .iter()
            .any(|&(k, v)| k == b"SUMI_POSIX_TRACE" && v == b"1");
        let mut posix = Posix::new(Sumi::new(ns, tty, ctl), startup.cwd, trace);
        *posix.fds() = fds;

        let mut random = [0u8; 16];
        let _ = sumi_rt::random_get(&mut random);
        // SAFETY: `c.ld` puts the ELF header and the program headers first in the image,
        // in its lowest `PT_LOAD`, at address 0 of the file: they are mapped, and readable
        // at `__ehdr_start`, the load base. No link fails without them: `_start` declares
        // the symbol weak, so a file linked another way would get the base itself here, and
        // this would read whatever its image has there (or fault at once). Such a file is
        // built wrong and harms only itself: its `AT_PHDR` is wrong and musl finds no
        // thread-local template.
        let ehdr = unsafe { &*core::ptr::addr_of!(__ehdr_start) };
        let headers = Headers::from_elf(ehdr, ehdr.as_ptr() as usize);
        let vector = Vector::build(&startup.args, &startup.env, random, headers);
        let argv = vector.argv();
        // musl keeps `argv` and `environ` for the process's life.
        core::mem::forget(vector);
        drop(startup);
        drop(boot);
        sys::install(posix, tty);

        // SAFETY: `argv` points at the vector built above, alive for the process's life (it was
        // forgotten); this is the process's main stack, and musl's start never returns.
        unsafe { enter(argv as usize) }
    }

    /// Runs musl's start on the main stack, with the vector at `argv` (its `argc` word).
    ///
    /// # Safety
    /// `argv` must be the address of a start-up vector (`argc`, then the argument pointers, the
    /// environment, the auxiliary vector) that lives as long as the process.
    unsafe fn enter(argv: usize) -> ! {
        let words = argv as *mut usize;
        // SAFETY: `words` is the vector `start` built: `argc`, then the argument pointers.
        let argc = unsafe { *words } as c_int;
        // SAFETY: as musl's start expects it, with `main` the C program's; it exits.
        unsafe { __libc_start_main(main, argc, words.add(1).cast(), 0, 0, 0) };
        sumi_rt::exit(EXIT_START_RETURNED)
    }
}
