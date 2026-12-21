//! The system manifest (stage 6L-3b): what a sealed system volume was built
//! for, so a trial is offered, armed and booted only when this system can
//! use it (owner ruling 2026-12-19; recovery spec "Trial system"). A sealed
//! volume carries nothing else that says so: its volume item names only its
//! name, uuid, kind and creation time, and `etc/image` only the image's
//! layout.
//!
//! The manifest is the file [`MANIFEST_FILE`] in the directory
//! [`MANIFEST_DIR`] at the volume's root (`/sys/etc/system` when served), a
//! regular file of at most [`MANIFEST_MAX`] bytes, exactly six lines, each
//! ended by one newline, lowercase hex of fixed width, nothing else:
//!
//! ```text
//! sumi system manifest 2
//! arch x86_64                    (or aarch64)
//! format 00010006                (the pool format revision, 8 hex digits)
//! incompat 0000000000000003      (the incompat bits the build reads, 16)
//! ro_compat 00000000000000fe     (the ro_compat bits it reads and writes, 16)
//! data 00000001                  (the supported system data version, 8)
//! ```
//!
//! Every other byte string is refused ([`SystemManifest::decode`] answers
//! `None`), another version included: unknown metadata is never taken as
//! compatible. The bytes are a file in the sealed tree, not a pool
//! structure: no feature bit, and the pool format is unchanged. xtask writes
//! [`SystemManifest::for_arch`]`(guest).encode()` as the made file
//! `etc/system` of every build's `sys` file list (`image::system_manifest`);
//! a pre-7D manifest names no data version and cannot justify a trial.
//! This does not change how an already selected default boots.
use alloc::string::String;
use core::fmt::Write;

/// The directory at a sealed system volume's root that holds the manifest.
pub const MANIFEST_DIR: &[u8] = b"etc";
/// The manifest's name in [`MANIFEST_DIR`].
pub const MANIFEST_FILE: &[u8] = b"system";
/// The manifest's path below the volume's root, as xtask's file list names it.
pub const MANIFEST_PATH: &str = "etc/system";
/// The longest manifest read; a longer file is refused unread.
pub const MANIFEST_MAX: usize = 128;
/// The one supported system data version (Stage 7D, D31). A trial
/// requires both this declaration and validation of the stored data.
/// An incompatible change requires a new version and a separate updater.
pub const SYSTEM_DATA_VERSION: u32 = 1;
/// The manifest's first line.
const HEADER: &str = "sumi system manifest 2";

/// The architectures a Sumi system is built for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SystemArch {
    X86_64,
    Aarch64,
}

impl SystemArch {
    /// The word the manifest uses.
    pub const fn name(self) -> &'static str {
        match self {
            SystemArch::X86_64 => "x86_64",
            SystemArch::Aarch64 => "aarch64",
        }
    }

    fn parse(word: &str) -> Option<Self> {
        [SystemArch::X86_64, SystemArch::Aarch64]
            .into_iter()
            .find(|a| a.name() == word)
    }

    /// The architecture this engine was compiled for: the running system's
    /// (on Sumi, the boot module's `kurafsd`), `None` on any other target,
    /// where no system is compatible.
    pub const fn this() -> Option<Self> {
        if cfg!(target_arch = "x86_64") {
            Some(SystemArch::X86_64)
        } else if cfg!(target_arch = "aarch64") {
            Some(SystemArch::Aarch64)
        } else {
            None
        }
    }
}

/// What a sealed system was built for ([module docs](self)).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SystemManifest {
    pub arch: SystemArch,
    /// The pool format revision its build reads (`FORMAT_VERSION`).
    pub format: u32,
    /// The pool incompat bits its build reads.
    pub incompat: u64,
    /// The pool ro_compat bits its build reads and writes.
    pub ro_compat: u64,
    /// Account and service data this system can use without migration.
    pub data: u32,
}

impl SystemManifest {
    /// The manifest of a system built with this engine for `arch`: this
    /// format revision and every feature bit this engine reads. xtask is to
    /// write it for the guest it builds.
    pub fn for_arch(arch: SystemArch) -> Self {
        SystemManifest {
            arch,
            format: super::FORMAT_VERSION,
            incompat: crate::pool::KNOWN_INCOMPAT,
            ro_compat: crate::pool::KNOWN_RO_COMPAT,
            data: SYSTEM_DATA_VERSION,
        }
    }

    /// The one byte form ([module docs](self)).
    pub fn encode(&self) -> String {
        let mut out = String::new();
        // Writing to a `String` cannot fail.
        let _ = write!(
            out,
            "{HEADER}\narch {}\nformat {:08x}\nincompat {:016x}\nro_compat {:016x}\ndata {:08x}\n",
            self.arch.name(),
            self.format,
            self.incompat,
            self.ro_compat,
            self.data
        );
        out
    }

    /// The manifest `bytes` hold, only in the one byte form [`encode`]
    /// writes (checked by encoding the answer again), else `None`.
    ///
    /// [`encode`]: SystemManifest::encode
    pub fn decode(bytes: &[u8]) -> Option<Self> {
        if bytes.len() > MANIFEST_MAX {
            return None;
        }
        let text = core::str::from_utf8(bytes).ok()?;
        let body = text.strip_suffix('\n')?;
        let mut lines = body.split('\n');
        if lines.next()? != HEADER {
            return None;
        }
        let mut field = |name: &str| {
            let line = lines.next()?;
            line.strip_prefix(name)?.strip_prefix(' ')
        };
        let arch = SystemArch::parse(field("arch")?)?;
        let format = u32::from_str_radix(field("format")?, 16).ok()?;
        let incompat = u64::from_str_radix(field("incompat")?, 16).ok()?;
        let ro_compat = u64::from_str_radix(field("ro_compat")?, 16).ok()?;
        let data = u32::from_str_radix(field("data")?, 16).ok()?;
        let manifest = SystemManifest {
            arch,
            format,
            incompat,
            ro_compat,
            data,
        };
        (manifest.encode().as_bytes() == bytes).then_some(manifest)
    }
}
