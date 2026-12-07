//! Hands system calls user ranges inside user space that the kernel cannot copy: unmapped, or
//! read-only for a copy out. Run by `copy_fault_returns_fault` with the kernel's early page
//! checks switched off (a ktest-only flag), so each case reaches the copy itself and faults
//! there: the copy must return `Fault`, never crash the kernel. Exits with 0 if every case was
//! `Fault`, otherwise with the number of the first that was not.
#![no_std]
#![no_main]

use sumi_rt::{Error, bootstrap, debug_write_raw, vmo_create, vmo_read_raw, vmo_write_raw};

macro_rules! check {
    ($n:expr, $cond:expr) => {
        if !$cond {
            return $n;
        }
    };
}

/// A user address with nothing mapped.
const UNMAPPED: u64 = 0x1000_0000;

#[unsafe(no_mangle)]
fn main() -> i64 {
    let Some(log) = bootstrap().take("debug_log") else {
        return 100;
    };
    // `debug_write` copies the text in.
    check!(1, debug_write_raw(log, UNMAPPED, 8) == Error::Fault as i64);
    let Ok(vmo) = vmo_create(4096) else {
        return 101;
    };
    // `vmo_write` copies in, `vmo_read` copies out.
    check!(2, vmo_write_raw(vmo, 0, UNMAPPED, 8) == Error::Fault as i64);
    check!(3, vmo_read_raw(vmo, 0, UNMAPPED, 8) == Error::Fault as i64);
    // Our own code is mapped, but read-only: a copy out faults on it too.
    let code = main as *const () as u64;
    check!(4, vmo_read_raw(vmo, 0, code, 8) == Error::Fault as i64);
    0
}
