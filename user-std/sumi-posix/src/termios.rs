//! termios on Sumi's terminal (phase 7.5b spec §5.2; invariant P4: the kernel knows no Linux
//! number, so the mapping lives here, in user space): Linux's kernel `struct termios` as
//! `ioctl`'s `TCGETS` writes it and `TCSETS` reads it, mapped onto the console's four
//! [`Modes`], and `TIOCGWINSZ`'s `struct winsize` from the console's [`Size`]. Pure: no system
//! call here (`calls.rs` asks the console through [`crate::calls::Os`]).
//!
//! **The mapping** (each way):
//!
//! | termios | console mode |
//! |---|---|
//! | `c_lflag` `ICANON` | `canonical` (the console's line editing) |
//! | `c_lflag` `ECHO` | `echo` |
//! | `c_lflag` `ISIG` | `keys_as_events` (Ctrl+C, Ctrl+Z, Ctrl+\ as events, not bytes) |
//! | `c_oflag` `OPOST` and `ONLCR` both | `map_newline` (output's LF shown as CR LF) |
//!
//! **Kept and reported back, with no effect:** every other `c_iflag` bit (`ICRNL`, `IXON`,
//! `BRKINT`, `INLCR`, `IGNCR`, `ISTRIP`, `IUTF8`, …), every `c_oflag` bit but `OPOST` and
//! `ONLCR`, all of `c_cflag` (so the speed, `CS8`, `CREAD`), `c_lflag`'s `ECHOE`, `ECHOK`,
//! `ECHONL`, `ECHOCTL`, `ECHOKE`, `ECHOPRT`, `IEXTEN`, `NOFLSH`, `TOSTOP` (and the rest), `c_line`,
//! and every `c_cc` (`VINTR`, `VERASE`, … and `VMIN`/`VTIME` too: a read in raw mode returns
//! what is there, at least one byte, whatever they say, so `VMIN` 0 and a `VTIME` still block:
//! see `calls.rs` for this and for what `TCSETSW` and `TCSETSF` leave undone). The console has
//! its own keys (Ctrl+C,
//! Backspace, Ctrl+U, Ctrl+W, Ctrl+D) and maps Enter to `\n` only in canonical mode (raw, it
//! is `\r`, as with `ICRNL` off).
//!
//! The first `TCGETS` reports Linux's defaults for a cooked terminal ([`Termios::linux_cooked`],
//! the kernel's `tty_std_termios`) with the four mapped bits as the console has them. From then
//! on the process keeps what it last set ([`report`] puts the console's modes over it), so an
//! unmapped bit it set is read back as set.

use sumi_proto::term::{Modes, Size};

/// The size of Linux's kernel `struct termios` on x86_64 (`asm-generic/termbits.h`): four
/// 32-bit flag words, `c_line`, then [`NCCS`] control characters. musl's `struct termios` is
/// larger (32 control characters, then the speeds) and begins with these 36 bytes, which is
/// all `TCGETS` writes and `TCSETS` reads, as on Linux.
pub const KERNEL_TERMIOS_SIZE: usize = 36;
/// The kernel's control characters (`NCCS` in `asm-generic/termbits.h`).
pub const NCCS: usize = 19;
/// `struct winsize`'s size: four `unsigned short`s.
pub const WINSIZE_SIZE: usize = 8;

// `ioctl` requests (`asm-generic/ioctls.h`).
pub const TCGETS: u64 = 0x5401;
pub const TCSETS: u64 = 0x5402;
pub const TCSETSW: u64 = 0x5403;
pub const TCSETSF: u64 = 0x5404;
pub const TIOCGWINSZ: u64 = 0x5413;

// `c_iflag` bits.
pub const BRKINT: u32 = 0o2;
pub const ICRNL: u32 = 0o400;
pub const IXON: u32 = 0o2000;
// `c_oflag` bits.
pub const OPOST: u32 = 0o1;
pub const ONLCR: u32 = 0o4;
// `c_cflag` bits: the speed (`B38400`), `CS8`, `CREAD`, `HUPCL`.
pub const B38400: u32 = 0o17;
pub const CS8: u32 = 0o60;
pub const CREAD: u32 = 0o200;
pub const HUPCL: u32 = 0o2000;
// `c_lflag` bits.
pub const ISIG: u32 = 0o1;
pub const ICANON: u32 = 0o2;
pub const ECHO: u32 = 0o10;
pub const ECHOE: u32 = 0o20;
pub const ECHOK: u32 = 0o40;
pub const ECHONL: u32 = 0o100;
pub const NOFLSH: u32 = 0o200;
pub const TOSTOP: u32 = 0o400;
pub const ECHOCTL: u32 = 0o1000;
pub const ECHOKE: u32 = 0o4000;
pub const IEXTEN: u32 = 0o100000;
// `c_cc` indices.
pub const VINTR: usize = 0;
pub const VTIME: usize = 5;
pub const VMIN: usize = 6;

/// Linux's kernel `struct termios`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Termios {
    pub iflag: u32,
    pub oflag: u32,
    pub cflag: u32,
    pub lflag: u32,
    pub line: u8,
    pub cc: [u8; NCCS],
}

impl Termios {
    /// What Linux gives a new terminal (`tty_std_termios`): `ICRNL | IXON` in; `OPOST | ONLCR`
    /// out; `B38400 | CS8 | CREAD | HUPCL`; `ISIG | ICANON | ECHO | ECHOE | ECHOK | ECHOCTL |
    /// ECHOKE | IEXTEN`; the line discipline 0; `INIT_C_CC` (`^C ^\ DEL ^U ^D 0 1 0 ^Q ^S ^Z 0
    /// ^R ^O ^W ^V 0`).
    pub const fn linux_cooked() -> Termios {
        Termios {
            iflag: ICRNL | IXON,
            oflag: OPOST | ONLCR,
            cflag: B38400 | CS8 | CREAD | HUPCL,
            lflag: ISIG | ICANON | ECHO | ECHOE | ECHOK | ECHOCTL | ECHOKE | IEXTEN,
            line: 0,
            cc: [
                0o3, 0o34, 0o177, 0o25, 0o4, 0, 1, 0, 0o21, 0o23, 0o32, 0, 0o22, 0o17, 0o27, 0o26,
                0, 0, 0,
            ],
        }
    }

    /// The kernel's layout: the four flag words (little-endian), `c_line`, `c_cc`.
    pub fn to_bytes(&self) -> [u8; KERNEL_TERMIOS_SIZE] {
        let mut out = [0u8; KERNEL_TERMIOS_SIZE];
        for (i, word) in [self.iflag, self.oflag, self.cflag, self.lflag]
            .into_iter()
            .enumerate()
        {
            out[4 * i..4 * i + 4].copy_from_slice(&word.to_le_bytes());
        }
        out[16] = self.line;
        out[17..].copy_from_slice(&self.cc);
        out
    }

    /// The termios `bytes` hold (the kernel's layout, as [`Termios::to_bytes`] writes it).
    pub fn from_bytes(bytes: &[u8; KERNEL_TERMIOS_SIZE]) -> Termios {
        let word = |i: usize| {
            let mut w = [0u8; 4];
            w.copy_from_slice(&bytes[4 * i..4 * i + 4]);
            u32::from_le_bytes(w)
        };
        let mut cc = [0u8; NCCS];
        cc.copy_from_slice(&bytes[17..]);
        Termios {
            iflag: word(0),
            oflag: word(1),
            cflag: word(2),
            lflag: word(3),
            line: bytes[16],
            cc,
        }
    }

    /// The console modes these flags ask for (see the module's table).
    pub const fn modes(&self) -> Modes {
        Modes {
            canonical: self.lflag & ICANON != 0,
            echo: self.lflag & ECHO != 0,
            keys_as_events: self.lflag & ISIG != 0,
            map_newline: self.oflag & (OPOST | ONLCR) == OPOST | ONLCR,
        }
    }
}

/// What `TCGETS` reports: `kept` (what the process last set, or [`Termios::linux_cooked`]) with
/// the four mapped bits as the console has them now (`modes`). Newline mapping on sets both
/// `OPOST` and `ONLCR`; off, it clears `ONLCR` only if both were set (so a process that set
/// `OPOST` alone reads back exactly that).
pub const fn report(kept: &Termios, modes: Modes) -> Termios {
    let mut t = *kept;
    t.lflag &= !(ICANON | ECHO | ISIG);
    if modes.canonical {
        t.lflag |= ICANON;
    }
    if modes.echo {
        t.lflag |= ECHO;
    }
    if modes.keys_as_events {
        t.lflag |= ISIG;
    }
    if modes.map_newline {
        t.oflag |= OPOST | ONLCR;
    } else if t.oflag & (OPOST | ONLCR) == OPOST | ONLCR {
        t.oflag &= !ONLCR;
    }
    t
}

/// `TIOCGWINSZ`'s `struct winsize` for the console's `size`: `ws_row`, `ws_col`, `ws_xpixel`,
/// `ws_ypixel` (the text area's pixels, clamped to 65 535).
pub fn winsize(size: Size) -> [u8; WINSIZE_SIZE] {
    let clamp = |v: u32| u16::try_from(v).unwrap_or(u16::MAX);
    let mut out = [0u8; WINSIZE_SIZE];
    for (i, v) in [size.rows, size.cols, clamp(size.width), clamp(size.height)]
        .into_iter()
        .enumerate()
    {
        out[2 * i..2 * i + 2].copy_from_slice(&v.to_le_bytes());
    }
    out
}
