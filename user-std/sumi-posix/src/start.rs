//! The C start file (consoles spec §18.2; Review Focus 1; ruling 75-L15).
//!
//! `_start` (on Sumi) reads the bootstrap and the start-up message (`sumi_rt::bootstrap`),
//! opens descriptors 0–2 from `fd:0`–`fd:2` (streams; or `fd:N:file`, a file connection),
//! keeps the job connection `tty` (for a C program's Rust library: [`crate::tty`]), and builds
//! what Linux's kernel would have put on the stack ([`Vector`]): `argc`, the arguments, a null,
//! the environment, a null, and the auxiliary vector:
//!
//! - `AT_PHDR`, `AT_PHENT`, `AT_PHNUM`: the program headers, mapped (the C linker script maps
//!   the ELF header and the program headers at `__ehdr_start`: ruling 75-L2). musl's
//!   `__init_tls` finds `PT_TLS` through them before `main`.
//! - `AT_PAGESZ` 4096, `AT_RANDOM` (16 bytes from `random_get`, musl's stack-protector seed),
//!   `AT_NULL`. No `AT_SYSINFO_EHDR`: Sumi has no vDSO, and musl (built with `VDSO_USEFUL`)
//!   would look for one if it were there.
//!
//! The vector lives on the heap, not the stack (the kernel's main stack is 64 KiB and a
//! start-up message may be as large): musl only reads it through `argv`. `_start` then maps a
//! stack of [`C_STACK_SIZE`] (1 MiB, ruling 75-L15, provisional until the owner's stack talk)
//! with an unmapped page below it, moves onto it and calls musl's
//! `__libc_start_main(main, argc, argv, …)`, which never returns. Nothing here runs musl code
//! before `__init_tls` sets the thread pointer (`errno` lives behind it).

use alloc::vec::Vec;

pub const AT_NULL: usize = 0;
pub const AT_PHDR: usize = 3;
pub const AT_PHENT: usize = 4;
pub const AT_PHNUM: usize = 5;
pub const AT_PAGESZ: usize = 6;
pub const AT_RANDOM: usize = 25;
/// The vDSO's address: never given (see the module docs).
pub const AT_SYSINFO_EHDR: usize = 33;

/// The C program's stack: 1 MiB (ruling 75-L15).
pub const C_STACK_SIZE: u64 = 1 << 20;
/// Where it is mapped: its own region, clear of `sumi_rt::vm`'s (`0x2000_0000_0000 ..
/// 0x4000_0000_0000`), of the fixed addresses older test programs use (`0x5000_0000_0000`)
/// and of `spawn_thread`'s stacks (`0x6000_0000_0000`). The page below it is never mapped, so
/// an overflow faults.
pub const C_STACK_BASE: u64 = 0x5800_0000_1000;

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

    use sumi_rt::{MAP_WRITE, handle_close, vmo_create, vmo_map};

    use super::{C_STACK_BASE, C_STACK_SIZE, Headers, Vector};
    use crate::calls::Posix;
    use crate::fd::{End, Fd, File, Table};
    use crate::sys::{self, Sumi};

    /// The exit code of a C program that could not get its stack (as a `std` program's that
    /// could not hold its start-up message).
    const EXIT_NO_MEMORY_AT_START: i64 = 102;

    type Main = unsafe extern "C" fn(c_int, *mut *mut c_char, *mut *mut c_char) -> c_int;

    unsafe extern "C" {
        /// The ELF header, mapped by the C linker script (`c.ld`'s `FILEHDR`).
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

    /// The entry point. The kernel enters it with a 16-byte-aligned stack and no return
    /// address; clearing `rbp` ends frame-pointer walks, and the `call` gives `start` the
    /// ABI's alignment.
    ///
    /// # Safety
    /// Only the kernel may jump here, once, at process start.
    #[unsafe(naked)]
    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn _start() -> ! {
        naked_asm!(
            "xor ebp, ebp",
            "and rsp, -16",
            "call {start}",
            "ud2",
            start = sym start,
        )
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
        let mut boot = sumi_rt::bootstrap();
        // Where a panic in this library is reported, if the process has a log.
        let _ = boot.take("debug_log");
        let ns = boot.take("ns");
        let tty = boot.take("tty");
        let mut fds = Table::new();
        for n in 0..3 {
            if let Some(fd) = standard(&mut boot, n) {
                // An empty table has room for three.
                let _ = fds.insert_at(n as i32, fd);
            }
        }
        let startup = boot.startup();
        let trace = startup
            .env
            .iter()
            .any(|&(k, v)| k == b"SUMI_POSIX_TRACE" && v == b"1");
        let mut posix = Posix::new(Sumi::new(ns), startup.cwd, trace);
        *posix.fds() = fds;

        let mut random = [0u8; 16];
        let _ = sumi_rt::random_get(&mut random);
        // SAFETY: `c.ld` maps the ELF header and the program headers at `__ehdr_start`
        // (a link without them leaves the symbol undefined and fails).
        let ehdr = unsafe { &*core::ptr::addr_of!(__ehdr_start) };
        let headers = Headers::from_elf(ehdr, ehdr.as_ptr() as usize);
        let vector = Vector::build(&startup.args, &startup.env, random, headers);
        let argv = vector.argv();
        // musl keeps `argv` and `environ` for the process's life.
        core::mem::forget(vector);
        drop(startup);
        drop(boot);
        sys::install(posix, tty);

        let stack = vmo_create(C_STACK_SIZE).and_then(|vmo| {
            let mapped = vmo_map(vmo, C_STACK_BASE, MAP_WRITE);
            // The mapping holds the object.
            let _ = handle_close(vmo);
            mapped
        });
        if stack.is_err() {
            sys::say("sumi-posix: no memory for the stack\n");
            sumi_rt::exit(EXIT_NO_MEMORY_AT_START);
        }
        // SAFETY: the stack's top is mapped writable and 16-byte aligned, and `enter` never
        // returns; `argv` points at the vector, alive for the process's life.
        unsafe { switch(C_STACK_BASE + C_STACK_SIZE, enter, argv as usize) }
    }

    /// Moves onto the stack whose top is `top` and calls `f(arg)` there.
    ///
    /// # Safety
    /// `top` must be the 16-byte-aligned top of mapped, writable, unused memory; nothing on
    /// the old stack is used again.
    #[unsafe(naked)]
    unsafe extern "C" fn switch(top: u64, f: extern "C" fn(usize) -> !, arg: usize) -> ! {
        naked_asm!(
            "mov rsp, rdi",
            "xor ebp, ebp",
            "mov rdi, rdx",
            "call rsi",
            "ud2",
        )
    }

    /// Runs musl's start on the new stack, with the vector at `argv` (its `argc` word).
    extern "C" fn enter(argv: usize) -> ! {
        let words = argv as *mut usize;
        // SAFETY: `words` is the vector `start` built: `argc`, then the argument pointers.
        let argc = unsafe { *words } as c_int;
        // SAFETY: as musl's start expects it, with `main` the C program's; it exits.
        unsafe { __libc_start_main(main, argc, words.add(1).cast(), 0, 0, 0) };
        sumi_rt::exit(EXIT_NO_MEMORY_AT_START)
    }
}
