//! The C start file (consoles spec §18.2; Review Focus 1; phase 7.5b Task 4).
//!
//! `_start` (on Sumi) first relocates the program (invariant P6: the kernel placed the image at a
//! random base and changed no byte of it; `relocate_or_exit` adds the base to every pointer the
//! data holds, `sumi_elf::reloc`, before any other code runs), then takes write away from the
//! run the linker marked read-only after relocation (invariant M6, phase 7.7:
//! `sumi_rt::protect_relro_or_exit`, exit 104 if the kernel refuses). It then reads the bootstrap and the
//! start-up message (`sumi_rt::bootstrap`), opens a descriptor for every `fd:N` it was given
//! (streams; or `fd:N:file`, a file connection: [`descriptors`], phase 7.6 spec §5.5.4, so a C
//! program sees `3>file` as fd 3), keeps the job connection (`tty:job` if the starter gave one, as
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
//!
//! **Two starts** (phase 7.7 Task 6). That is the start of a *static* C program, which holds
//! this library itself: `_start`, here. A *dynamic* C program holds neither musl nor this
//! library: both are in `libc.so`, which the kernel maps beside the program and enters
//! first. `libc.so` is this library built with the feature `dso`: no `_start`, and
//! `_dlstart` instead ([`crate::dlstart`]), which does the same work ([`entry::begin`]) and
//! hands musl's run-time linker a vector that describes the program ([`Dynamic`]), on the
//! main stack.
//!
//! **A marked start** (phase 7.7 Task 8, invariant A8). When the start-up message's flags
//! hold `FLAG_SECURE`, the starter gave the program more authority than whoever chose its
//! environment (`privd`, for `sudo`). The vector then says `AT_SECURE = 1`, in a dynamic
//! program's (where the entry is always there, 0 otherwise) and in a static one's (which
//! has it only then, and is otherwise as it was): musl sets `libc.secure`, ignores
//! `LD_PRELOAD` and `LD_LIBRARY_PATH`, and makes sure descriptors 0–2 are open. The handle
//! `sys`, the system image as the starter sees it, is kept, and the process's Linux state
//! is told ([`crate::calls::Posix::mark`]): the image's paths go through `sys` and code is
//! mapped only from there. The mark is not inherited: nothing here passes it on.

use alloc::vec::Vec;

use sumi_abi::Handle;

use crate::fd::{End, Fd, File, MAX_FDS};

pub const AT_NULL: usize = 0;
pub const AT_PHDR: usize = 3;
pub const AT_PHENT: usize = 4;
pub const AT_PHNUM: usize = 5;
pub const AT_PAGESZ: usize = 6;
/// Where the run-time linker itself is loaded.
pub const AT_BASE: usize = 7;
/// The program's entry point.
pub const AT_ENTRY: usize = 9;
pub const AT_UID: usize = 11;
pub const AT_EUID: usize = 12;
pub const AT_GID: usize = 13;
pub const AT_EGID: usize = 14;
/// Not 0: the program runs with more authority than whoever asked for it, and musl then
/// trusts nothing of the environment.
pub const AT_SECURE: usize = 23;
pub const AT_RANDOM: usize = 25;
/// The vDSO's address: never given (see the module docs).
pub const AT_SYSINFO_EHDR: usize = 33;

/// The descriptors a process starts with (phase 7.6 spec §5.5.4): one for each `fd:N` (a
/// stream) or `fd:N:file` (a file connection) among its start-up handles, N below
/// [`MAX_FDS`], lowest first, each handle taken with `take` (once: a name names one handle).
/// Descriptor 0 is read, 1 and 2 written, as a starter passes them. From 3 up the name says
/// nothing of the way: a stream is read if `reads` says its handle may read (Fude passes a
/// read file's pump that way, `3<f`), else written; a file connection is read and written,
/// its server's rights deciding.
pub fn descriptors(
    mut take: impl FnMut(&str) -> Option<Handle>,
    mut reads: impl FnMut(Handle) -> bool,
) -> Vec<(i32, Fd)> {
    let mut table = Vec::new();
    // `fd:N:file`'s bytes, written in place (no allocation a name).
    let mut name = [0u8; 16];
    for n in 0..MAX_FDS {
        let len = fd_name(n, &mut name);
        // The bytes written are ASCII.
        let Ok(stream_name) = core::str::from_utf8(&name[..len]) else {
            continue;
        };
        let standard = n < 3;
        if let Some(h) = take(stream_name) {
            let end = match n {
                0 => End::Reader,
                1 | 2 => End::Writer,
                _ if reads(h) => End::Reader,
                _ => End::Writer,
            };
            table.push((n as i32, Fd::Stream(h, end)));
            continue;
        }
        name[len..len + 5].copy_from_slice(b":file");
        let Ok(file_name) = core::str::from_utf8(&name[..len + 5]) else {
            continue;
        };
        if let Some(conn) = take(file_name) {
            let (readable, writable) = if standard {
                (n == 0, n != 0)
            } else {
                (true, true)
            };
            table.push((
                n as i32,
                Fd::File(File::new(conn, readable, writable, false)),
            ));
        }
    }
    table
}

/// Writes `fd:N` for `n` into `out`: its length.
fn fd_name(n: usize, out: &mut [u8; 16]) -> usize {
    out[..3].copy_from_slice(b"fd:");
    let mut digits = [0u8; 8];
    let mut count = 0;
    let mut rest = n;
    loop {
        digits[count] = b'0' + (rest % 10) as u8;
        count += 1;
        rest /= 10;
        if rest == 0 {
            break;
        }
    }
    for i in 0..count {
        out[3 + i] = digits[count - 1 - i];
    }
    3 + count
}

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

/// The pages of a loaded ELF file that the loader mapped without write: every `PT_LOAD` of
/// `headers` (the file's ELF header and its program-header table) that has no `PF_W`, as
/// runs of whole pages, start to end, in memory where the file was loaded at `base` (added
/// to a position-independent file's addresses; a fixed-address file's are taken as they
/// are). For `mprotect` (phase 7.7 Task 7, invariant P10): asking for write on such a page
/// is an error, since nothing can give it. Headers that are not ELF's, or a header that
/// lies outside `headers` or wraps: no run for it.
pub fn read_only_runs(headers: &[u8], base: u64) -> Vec<(u64, u64)> {
    const PAGE: u64 = 4096;
    const ET_DYN: u16 = 3;
    const PT_LOAD: u32 = 1;
    const PF_W: u32 = 2;
    let Some(table) = Headers::from_elf(headers, 0) else {
        return Vec::new();
    };
    let base = match u16::from_le_bytes([headers[16], headers[17]]) {
        ET_DYN => base,
        _ => 0,
    };
    let u64_at = |h: &[u8], at: usize| u64::from_le_bytes(h[at..at + 8].try_into().expect("8"));
    let u32_at = |h: &[u8], at: usize| u32::from_le_bytes(h[at..at + 4].try_into().expect("4"));
    (0..table.phnum)
        .filter_map(|i| {
            let at = table.phdr.checked_add(i.checked_mul(table.phent)?)?;
            // An `Elf64_Phdr`'s 56 bytes.
            let h = headers.get(at..at.checked_add(56)?)?;
            if u32_at(h, 0) != PT_LOAD || u32_at(h, 4) & PF_W != 0 {
                return None;
            }
            let first = base.checked_add(u64_at(h, 16))?;
            let end = first
                .checked_add(u64_at(h, 40))?
                .checked_next_multiple_of(PAGE)?;
            let start = first - first % PAGE;
            (start < end).then_some((start, end))
        })
        .collect()
}

/// What the vector of a dynamic program says beside a static one's (phase 7.7 Task 6): musl's
/// run-time linker (`__dls2`, `__dls3` in `libc.so`) finds the program, itself and the
/// start's trust through it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Dynamic {
    /// The **program's** header table (`AT_PHDR`), not `libc.so`'s: were it the linker's own,
    /// musl would take itself for a command run with the program as its argument.
    pub phdr: usize,
    /// The size of one header (`AT_PHENT`).
    pub phent: usize,
    /// How many (`AT_PHNUM`).
    pub phnum: usize,
    /// Where `libc.so` is loaded (`AT_BASE`).
    pub base: usize,
    /// The program's entry point (`AT_ENTRY`): where musl's linker jumps when it is done.
    pub entry: usize,
    /// The process's user id: `AT_UID` and `AT_EUID`. Sumi has no set-uid files, so the two
    /// are one; musl only asks that the pair be there and equal.
    pub uid: u32,
    /// Its primary group: `AT_GID` and `AT_EGID`.
    pub gid: u32,
}

impl Dynamic {
    /// For the program whose ELF header is `ehdr` (at least its 64 bytes), in memory at the
    /// address `at`, with `libc.so` at `base`, the program's entry point `entry` and the
    /// process's `uid` and `gid`. `None` if `ehdr` is short or no ELF header:
    /// nothing was loaded as a program (`libc.so` was started as one itself).
    pub fn of_program(
        ehdr: &[u8],
        at: usize,
        base: usize,
        entry: usize,
        uid: u32,
        gid: u32,
    ) -> Option<Dynamic> {
        let headers = Headers::from_elf(ehdr, at)?;
        Some(Dynamic {
            phdr: headers.phdr,
            phent: headers.phent,
            phnum: headers.phnum,
            base,
            entry,
            uid,
            gid,
        })
    }
}

/// Where `_dlstart` puts a vector of `count` words on the main stack whose top is `top`: as
/// high as it goes with `argc`, its first word, on a 16-byte boundary (the ABI's alignment
/// at a program's entry: musl's linker ends with the stack pointer there). The assembly in
/// [`crate::dlstart`] computes the same (`sub rsp, 8 * count`, `and rsp, -16`); this is its
/// arithmetic where a host test can check it (pre-flight A2).
pub const fn stack_place(top: usize, count: usize) -> usize {
    (top - count * 8) & !15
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
    /// `AT_PHDR`). That is a static program's. With `dynamic` (a dynamic program's, built
    /// in `libc.so`) the headers are `dynamic`'s and `headers` is not read, and the vector
    /// gains `AT_BASE`, `AT_ENTRY`, the four identity entries and `AT_SECURE`.
    ///
    /// `secure`: the start is marked (`FLAG_SECURE` in the start-up message, phase 7.7 Task
    /// 8). `AT_SECURE` is then 1: in a dynamic vector, where it is 0 otherwise, and in a
    /// static one, which has the entry only then (an unmarked static vector is as it always
    /// was).
    pub fn build(
        args: &[&[u8]],
        env: &[(&[u8], &[u8])],
        random: [u8; 16],
        headers: Option<Headers>,
        dynamic: Option<Dynamic>,
        secure: bool,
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

        let mut aux = Vec::with_capacity(13);
        let headers = match dynamic {
            Some(d) => Some(Headers {
                phdr: d.phdr,
                phent: d.phent,
                phnum: d.phnum,
            }),
            None => headers,
        };
        if let Some(h) = headers {
            aux.extend([(AT_PHDR, h.phdr), (AT_PHENT, h.phent), (AT_PHNUM, h.phnum)]);
        }
        if let Some(d) = dynamic {
            aux.extend([(AT_BASE, d.base), (AT_ENTRY, d.entry)]);
        }
        aux.extend([(AT_PAGESZ, 4096), (AT_RANDOM, base + random_at)]);
        if let Some(d) = dynamic {
            let (uid, gid) = (d.uid as usize, d.gid as usize);
            aux.extend([
                (AT_UID, uid),
                (AT_EUID, uid),
                (AT_GID, gid),
                (AT_EGID, gid),
                (AT_SECURE, usize::from(secure)),
            ]);
        } else if secure {
            aux.push((AT_SECURE, 1));
        }
        aux.push((AT_NULL, 0));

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

    /// Gives the vector the process's life (musl keeps `argv` and `environ` for it): where
    /// its words start, and how many they are.
    pub fn leak(self) -> (*const usize, usize) {
        let words = (self.words.as_ptr(), self.words.len());
        core::mem::forget(self);
        words
    }
}

#[cfg(target_os = "sumi")]
pub(crate) mod entry {
    use sumi_rt::Handle;

    use super::{Dynamic, Headers, Vector};
    use crate::calls::Posix;
    use crate::fd::Table;
    use crate::sys::{self, Sumi};

    /// Whether the stream end `h` may be read: a duplicate with `READ` alone is made (and
    /// closed) only if `h` has it, since a duplicate's rights are a subset of its handle's.
    fn stream_reads(h: Handle) -> bool {
        match sumi_rt::handle_duplicate(h, sumi_abi::rights::READ) {
            Ok(probe) => {
                let _ = sumi_rt::handle_close(probe);
                true
            }
            Err(_) => false,
        }
    }

    /// Tells `posix` which pages of a file the kernel loaded for this process were mapped
    /// without write ([`read_only_runs`](super::read_only_runs)), so `mprotect` refuses
    /// write there instead of answering a 0 that would be untrue (invariant P10).
    ///
    /// # Safety
    /// `ehdr` is the address a file the kernel loaded for this process was loaded at (the
    /// program, or `libc.so`), with its ELF header and program-header table mapped
    /// readable from there, as Sumi's linker scripts and the linker's default layout place
    /// them.
    pub(crate) unsafe fn note_image(posix: &mut Posix<Sumi>, ehdr: *const u8) {
        // SAFETY: the caller's contract: the ELF header's 64 bytes are mapped there.
        let head = unsafe { core::slice::from_raw_parts(ehdr, sumi_elf::EHDR_SIZE) };
        let Ok(len) = sumi_elf::headers_len(head) else {
            return;
        };
        // SAFETY: as above, for the header and the table it names (`len` bytes, at most
        // `HEADERS_MAX`), which the file's first segment holds.
        let headers = unsafe { core::slice::from_raw_parts(ehdr, len) };
        for (start, end) in super::read_only_runs(headers, ehdr as u64) {
            posix.note_lowered(start, end - start);
        }
    }

    /// What every C process does at its start, before any of musl runs, whichever start it
    /// has (a static program's `_start`, or `libc.so`'s `_dlstart` for a dynamic one): reads
    /// the bootstrap and the start-up message, opens its descriptors (every `fd:N`), keeps the
    /// job connection and `ctl`, marks the terminals, makes the process's Linux state
    /// ([`Posix`]), builds the start-up vector and installs the state for musl's system
    /// calls. The bootstrap message is read here, once: whoever runs this owns it.
    ///
    /// `describe` says which program the vector is for, once the descriptors are there (so
    /// it can write to descriptor 2; its second argument is the process's log handle, if it
    /// has one): the headers of a static program, or a dynamic one's [`Dynamic`].
    ///
    /// The vector's words, on the heap for the process's life: where they start (at `argc`)
    /// and how many they are.
    pub(crate) fn begin(
        describe: impl FnOnce(&mut Posix<Sumi>, Option<Handle>) -> (Option<Headers>, Option<Dynamic>),
    ) -> (*const usize, usize) {
        let mut boot = sumi_rt::bootstrap();
        // Where a panic in this library is reported, if the process has a log.
        let log = boot.take("debug_log");
        let ns = boot.take("ns");
        // The system image as the starter sees it (a marked start's; never used otherwise).
        let image = boot.take("sys");
        let tty = boot.take("tty:job").or_else(|| boot.take("tty"));
        let ctl = boot.take("ctl");
        crate::gui::install(
            boot.take("direct"),
            boot.take("application"),
            boot.take("window"),
        );
        let mut fds = Table::new();
        // Every `fd:N` and `fd:N:file` (phase 7.6 spec §5.5.4), each below `MAX_FDS`: the
        // table has room for each.
        for (n, fd) in super::descriptors(|name| boot.take(name), stream_reads) {
            let _ = fds.insert_at(n, fd);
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
        let mut posix = Posix::new(Sumi::new(ns, image, tty, ctl), startup.cwd, trace);
        // The starter's mark (invariant A8): from here the image's paths go through `sys`
        // (or nowhere, without one), and the vector says `AT_SECURE`.
        posix.mark(startup.flags, image.is_some());
        let secure = posix.secure();
        *posix.fds() = fds;
        let (headers, dynamic) = describe(&mut posix, log);

        let mut random = [0u8; 16];
        let _ = sumi_rt::random_get(&mut random);
        let vector = Vector::build(
            &startup.args,
            &startup.env,
            random,
            headers,
            dynamic,
            secure,
        );
        // musl keeps `argv` and `environ` for the process's life.
        let words = vector.leak();
        drop(startup);
        drop(boot);
        sys::install(posix, tty);
        words
    }

    /// A static C program's own start: the program holds this library and musl (`libc.a`).
    /// `libc.so` has none of it ([`crate::dlstart`] is its start).
    #[cfg(not(feature = "dso"))]
    mod own {
        use core::arch::naked_asm;
        use core::ffi::{c_char, c_int};

        use super::super::Headers;
        use super::begin;

        /// The exit code of a C program whose `__libc_start_main` returned, which it never
        /// does (it ends with `exit(main(…))`): `main` was not run to its end. 102, the code
        /// of a start that failed before `main`, as a `std` program's that had no memory for
        /// its start-up message (`EXIT_NO_MEMORY_AT_START` there).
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

        /// The entry point. The kernel enters it with a 16-byte-aligned stack (the main
        /// stack) and no return address; clearing `rbp` ends frame-pointer walks, and each
        /// `call` gives its callee the ABI's alignment.
        ///
        /// The first thing it does is relocate the program (invariant P6), as `sumi-rt`'s and
        /// `std`'s `_start` do: the kernel loaded the image at a base of its choosing, so
        /// every pointer stored in its data still counts from 0 until [`relocate_or_exit`]
        /// has added the base. Both arguments are taken relative to the instruction pointer,
        /// which needs no relocation: the image's base (`__ehdr_start`) and its dynamic table
        /// (`_DYNAMIC`). Both are weak: a file without them relocates nothing.
        ///
        /// # Safety
        /// Only the kernel may jump here, once, at process start.
        #[unsafe(naked)]
        #[unsafe(no_mangle)]
        pub unsafe extern "C" fn _start() -> ! {
            #[cfg(target_arch = "aarch64")]
            naked_asm!(
                ".weak __ehdr_start", ".weak _DYNAMIC",
                "mov x29,xzr",
                "adrp x0, __ehdr_start", "add x0,x0,:lo12:__ehdr_start",
                "adrp x1, _DYNAMIC", "add x1,x1,:lo12:_DYNAMIC",
                "bl {relocate}", "bl {start}", "brk #0",
                relocate=sym relocate_or_exit, start=sym start,
            );
            #[cfg(target_arch = "x86_64")]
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
        /// image's base and its dynamic table), or ends the program with
        /// `EXIT_BAD_RELOCATION` (103) if they are not all of the one kind a self-contained
        /// file has. A C-ABI function, so that the assembly in `_start` relies on nothing the
        /// compiler does not promise (pre-flight A6).
        ///
        /// It runs before relocation, and so must not read a relocated pointer or panic: no
        /// `static`, no formatting, no slice, and no call to a function of another crate that
        /// is not inlined (such a call goes through the table of addresses, which is not
        /// relocated yet). `relocate` keeps the same rule and is always inlined; `exit` is
        /// one inline system call.
        ///
        /// # Safety
        /// Called once, by `_start`, with the image's base and the address of its dynamic
        /// table (or null, and then any base), before any other code of the program runs.
        #[inline(never)]
        unsafe extern "C" fn relocate_or_exit(base: usize, dynamic: *const u64) {
            // SAFETY: the caller's contract is `relocate`'s: the running image's own base and
            // dynamic table, its relocated places writable (`c.ld` puts them in the writable
            // segment, and the build checks it), nothing else running yet.
            if unsafe { sumi_elf::reloc::relocate(base, dynamic) }.is_err() {
                sumi_rt::exit(sumi_elf::reloc::EXIT_BAD_RELOCATION);
            }
        }

        extern "C" fn start() -> ! {
            // The program is relocated: nothing writes its RELRO run again (the thread-local
            // template, the constructor tables, the relocated constants, the dynamic section,
            // the table of addresses), so it loses write for good before any other code runs
            // (invariant M6; exit 104 if the kernel refuses).
            // SAFETY: `c.ld` puts the ELF header and the program headers first in the image,
            // at `__ehdr_start`, the load base, and `relocate_or_exit` has run.
            unsafe { sumi_rt::protect_relro_or_exit(core::ptr::addr_of!(__ehdr_start).cast()) };
            let (argv, _) = begin(|posix, _| {
                // What cannot be written, for `mprotect`: the pages loaded without write,
                // and the run just lowered. Asking for write there is an error, not a 0
                // that would be untrue (invariant P10).
                let own: *const u8 = core::ptr::addr_of!(__ehdr_start).cast();
                // SAFETY: as for `protect_relro_or_exit` above: the program's own headers,
                // at its load base.
                let relro = unsafe {
                    super::note_image(posix, own);
                    sumi_elf::reloc::relro_pages(own)
                };
                if let Some((start, end)) = relro {
                    posix.note_lowered(start as u64, (end - start) as u64);
                }
                // SAFETY: `c.ld` puts the ELF header and the program headers first in the
                // image, in its lowest `PT_LOAD`, at address 0 of the file: they are mapped,
                // and readable at `__ehdr_start`, the load base. No link fails without them:
                // `_start` declares the symbol weak, so a file linked another way would get
                // the base itself here, and this would read whatever its image has there (or
                // fault at once). Such a file is built wrong and harms only itself: its
                // `AT_PHDR` is wrong and musl finds no thread-local template.
                let ehdr = unsafe { &*core::ptr::addr_of!(__ehdr_start) };
                (Headers::from_elf(ehdr, ehdr.as_ptr() as usize), None)
            });
            // SAFETY: `argv` points at the vector `begin` built, alive for the process's life;
            // this is the process's main stack, and musl's start never returns.
            unsafe { enter(argv as usize) }
        }

        /// Runs musl's start on the main stack, with the vector at `argv` (its `argc` word).
        ///
        /// # Safety
        /// `argv` must be the address of a start-up vector (`argc`, then the argument
        /// pointers, the environment, the auxiliary vector) that lives as long as the
        /// process.
        unsafe fn enter(argv: usize) -> ! {
            let words = argv as *mut usize;
            // SAFETY: `words` is the vector `start` built: `argc`, then the argument pointers.
            let argc = unsafe { *words } as c_int;
            // SAFETY: as musl's start expects it, with `main` the C program's; it exits.
            unsafe { __libc_start_main(main, argc, words.add(1).cast(), 0, 0, 0) };
            sumi_rt::exit(EXIT_START_RETURNED)
        }
    }
}
