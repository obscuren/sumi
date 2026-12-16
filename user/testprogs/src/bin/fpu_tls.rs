//! Checks that its FPU/SSE registers and FS base are its own, for a kernel test that runs
//! several at once (spec §8.4). Its bootstrap passes `args`, a channel end holding one message:
//! a seed (a `u64`, little-endian), optionally followed by a nonzero `u64` asking it to *hold*
//! (below). It
//! 1. checks that it starts from the default state (x87 control word 0x037F, MXCSR 0x1F80,
//!    every XMM register zero);
//! 2. maps a read-only page holding the seed at `0x5000_0000 + seed * 0x1000` and makes that
//!    its FS base;
//! 3. loads XMM0–XMM15 with values derived from the seed, and MXCSR with `0x1F80` plus the
//!    seed's rounding bits (`seed & 0x6000`);
//! 4. runs [`ROUNDS`] rounds. Every 100 it yields; every 2000 it blocks for about a tick (so
//!    cores go idle and steal it to another core); every round it checks each XMM register,
//!    MXCSR and an FS-relative read (`fs:[0]` must be the seed), and notes the core it runs on;
//!    Asked to hold, halfway through it writes `hold` to `args` and goes on with the same
//!    rounds (checks, yields, naps) until a message arrives on `args` (at most [`HOLD_MAX`]
//!    rounds), reads it, and finishes. Meanwhile the kernel test moves it between cores, so
//!    its state is checked across a migration it knows happened (ruling S24);
//! 5. checks that `set_fs_base` refuses `USER_TOP` and a kernel-half address with `Invalid`,
//!    leaving the FS base as it was.
//!
//! The program is soft-float: the compiler never uses the XMM registers, so values loaded by
//! inline assembly stay there unless the kernel loses them.
//!
//! It then writes the set of cores it ran on (a `u64` bit mask, little-endian) back to `args`
//! and exits with 0. Any failed check exits with its number: 1 no `args`, 2 no seed, 3 not the
//! default state, 4 the page could not be mapped, 5 `set_fs_base` failed, 6 the short wait did
//! not time out, 7 a register or the FS read changed, 8 a bad FS base was not `Invalid`, 9 the
//! state changed after that, 10 the report could not be written, 11 the `hold` note could not
//! be written, 12 no message ended the hold within [`HOLD_MAX`] rounds, 13 it could not be
//! read.
#![no_std]
#![no_main]

use core::arch::asm;

use sumi_rt::{
    Error, Handle, MsgInfo, SIG_READABLE, bootstrap, channel_read_blocking, channel_write,
    cpu_current, deadline_after, set_fs_base, vmo_create, vmo_map, vmo_write, wait_one, yield_now,
};

/// Rounds of checks.
const ROUNDS: u32 = 20_000;
/// Where the FS pages go: `FS_REGION + seed * 0x1000`.
const FS_REGION: u64 = 0x5000_0000;
/// The top of user space (`sumi_elf::USER_TOP`): the first address `set_fs_base` refuses.
const USER_TOP: u64 = 0x0000_8000_0000_0000;
/// MXCSR at reset (every exception masked, round to nearest).
#[cfg(target_arch = "x86_64")]
const DEFAULT_MXCSR: u32 = 0x1F80;
/// The x87 control word after `FNINIT`.
#[cfg(target_arch = "x86_64")]
const DEFAULT_FCW: u16 = 0x037F;
/// The short wait every 2000 rounds: about a tick (4 ms).
const NAP_NS: u64 = 4_000_000;
/// The most rounds a hold lasts.
const HOLD_MAX: u32 = 10_000_000;

#[unsafe(no_mangle)]
fn main() -> i64 {
    let mut boot = bootstrap();
    let Some(args) = boot.take("args") else {
        return 1;
    };
    let mut buf = [0u8; 16];
    let mut info = MsgInfo::default();
    if channel_read_blocking(args, &mut buf, &mut [], &mut info).is_err()
        || (info.bytes != 8 && info.bytes != 16)
    {
        return 2;
    }
    let seed = u64::from_le_bytes(buf[..8].try_into().unwrap_or_default());
    let hold = info.bytes == 16 && buf[8..] != [0; 8];
    #[cfg(target_arch = "aarch64")]
    if fpcr() != 0 {
        return 3;
    }
    #[cfg(target_arch = "x86_64")]
    if fcw() != DEFAULT_FCW || mxcsr() != DEFAULT_MXCSR || xmm() != [(0, 0); 16] {
        return 3;
    }
    let fs = FS_REGION + seed * 0x1000;
    let mapped = vmo_create(4096).and_then(|vmo| {
        vmo_write(vmo, 0, &seed.to_le_bytes())?;
        vmo_map(vmo, fs, 0)
    });
    if mapped.is_err() {
        return 4;
    }
    if set_fs_base(fs).is_err() {
        return 5;
    }
    #[cfg(target_arch = "aarch64")]
    let control = ((seed as u32 >> 13) & 3) << 22;
    #[cfg(target_arch = "x86_64")]
    let control = DEFAULT_MXCSR | (seed as u32 & 0x6000);
    #[cfg(target_arch = "x86_64")]
    load_xmm(seed);
    #[cfg(target_arch = "x86_64")]
    set_mxcsr(control);
    #[cfg(target_arch = "aarch64")]
    unsafe {
        asm!("msr fpcr, {}",in(reg)control as u64,options(nostack));
    }
    let mut cores = 0u64;
    for i in 0..ROUNDS {
        if let Err(code) = round(args, i, seed, control, &mut cores) {
            return code;
        }
        if hold && i == ROUNDS / 2 {
            if channel_write(args, b"hold", &[]).is_err() {
                return 11;
            }
            let mut j = 0;
            while j % 100 != 0 || wait_one(args, SIG_READABLE, 0).is_err() {
                if j == HOLD_MAX {
                    return 12;
                }
                if let Err(code) = round(args, j, seed, control, &mut cores) {
                    return code;
                }
                j += 1;
            }
            let mut go = [0u8; 8];
            if channel_read_blocking(args, &mut go, &mut [], &mut info).is_err() {
                return 13;
            }
        }
    }
    if set_fs_base(USER_TOP) != Err(Error::Invalid)
        || set_fs_base(0xFFFF_8000_0000_0000) != Err(Error::Invalid)
    {
        return 8;
    }
    if !state_holds(seed, control) {
        return 9;
    }
    if channel_write(args, &cores.to_le_bytes(), &[]).is_err() {
        return 10;
    }
    0
}

/// Round `i`: yields every 100 rounds and naps for about a tick every 2000, then checks the
/// state (`Err(7)` if it changed) and notes the core in `cores`.
fn round(args: Handle, i: u32, seed: u64, control: u32, cores: &mut u64) -> Result<(), i64> {
    if i % 100 == 0 {
        yield_now();
    }
    if i % 2000 == 1999 && wait_one(args, 0, deadline_after(NAP_NS)) != Err(Error::TimedOut) {
        return Err(6);
    }
    if !state_holds(seed, control) {
        return Err(7);
    }
    *cores |= 1 << cpu_current();
    Ok(())
}

/// Whether every XMM register, MXCSR and the FS-relative read still hold what this process
/// put there.
#[cfg(target_arch = "x86_64")]
fn state_holds(seed: u64, control: u32) -> bool {
    let expected: [(u64, u64); 16] = core::array::from_fn(|n| expected(seed, n as u64));
    xmm() == expected && mxcsr() == control && fs_word() == seed
}

/// The value XMM`n` holds: (low, high) quadwords, derived from the seed (splitmix64).
fn expected(seed: u64, n: u64) -> (u64, u64) {
    let mix = |i: u64| {
        let mut z = seed
            .wrapping_mul(0x9E37_79B9_7F4A_7C15)
            .wrapping_add(i.wrapping_mul(0xBF58_476D_1CE4_E5B9));
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    };
    (mix(2 * n), mix(2 * n + 1))
}

/// Loads XMM0–XMM15 with the values [`expected`] gives.
#[cfg(target_arch = "x86_64")]
fn load_xmm(seed: u64) {
    macro_rules! load {
        ($($n:literal),*) => {$({
            let (lo, hi) = expected(seed, $n);
            // SAFETY: writes only XMM`n`, which this soft-float program never uses otherwise.
            unsafe {
                asm!(
                    concat!("movq xmm", $n, ", {lo}"),
                    concat!("pinsrq xmm", $n, ", {hi}, 1"),
                    lo = in(reg) lo,
                    hi = in(reg) hi,
                    options(nostack, nomem, preserves_flags),
                )
            };
        })*};
    }
    load!(0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15);
}

/// The (low, high) quadwords of XMM0–XMM15.
#[cfg(target_arch = "x86_64")]
fn xmm() -> [(u64, u64); 16] {
    macro_rules! read {
        ($($n:literal),*) => {[$({
            let (lo, hi): (u64, u64);
            // SAFETY: only reads XMM`n` into general-purpose registers.
            unsafe {
                asm!(
                    concat!("movq {lo}, xmm", $n),
                    concat!("pextrq {hi}, xmm", $n, ", 1"),
                    lo = out(reg) lo,
                    hi = out(reg) hi,
                    options(nostack, nomem, preserves_flags),
                )
            };
            (lo, hi)
        }),*]};
    }
    read!(0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15)
}

#[cfg(target_arch = "x86_64")]
fn mxcsr() -> u32 {
    let mut value = 0u32;
    // SAFETY: stores MXCSR into `value`.
    unsafe {
        asm!("stmxcsr dword ptr [{}]", in(reg) &mut value, options(nostack, preserves_flags))
    };
    value
}

#[cfg(target_arch = "x86_64")]
fn set_mxcsr(value: u32) {
    // SAFETY: `value` has only defined MXCSR bits (exception masks and rounding control).
    unsafe {
        asm!("ldmxcsr dword ptr [{}]", in(reg) &value, options(nostack, readonly, preserves_flags))
    };
}

#[cfg(target_arch = "x86_64")]
fn fcw() -> u16 {
    let mut value = 0u16;
    // SAFETY: stores the x87 control word into `value`.
    unsafe { asm!("fnstcw word ptr [{}]", in(reg) &mut value, options(nostack, preserves_flags)) };
    value
}

/// The quadword at `fs:[0]`.
#[cfg(target_arch = "x86_64")]
fn fs_word() -> u64 {
    let value;
    // SAFETY: the FS base points at the mapped page holding the seed.
    unsafe {
        asm!("mov {}, qword ptr fs:[0]", out(reg) value, options(nostack, readonly, preserves_flags))
    };
    value
}

#[cfg(target_arch = "aarch64")]
fn fpcr() -> u32 {
    let value: u64;
    unsafe {
        asm!("mrs {},fpcr",out(reg)value,options(nostack));
    }
    value as u32
}

#[cfg(target_arch = "aarch64")]
fn state_holds(seed: u64, control: u32) -> bool {
    // AAPCS64 allows Rust to use vector registers between calls. Load and
    // verify every lane around a real scheduling point inside one asm block.
    let input: [(u64, u64); 32] = core::array::from_fn(|i| expected(seed, i as u64));
    let mut output = [(0u64, 0u64); 32];
    let word: u64;
    unsafe {
        asm!(
            "ldp q0,q1,[{src},#0]",
            "ldp q2,q3,[{src},#32]",
            "ldp q4,q5,[{src},#64]",
            "ldp q6,q7,[{src},#96]",
            "ldp q8,q9,[{src},#128]",
            "ldp q10,q11,[{src},#160]",
            "ldp q12,q13,[{src},#192]",
            "ldp q14,q15,[{src},#224]",
            "ldp q16,q17,[{src},#256]",
            "ldp q18,q19,[{src},#288]",
            "ldp q20,q21,[{src},#320]",
            "ldp q22,q23,[{src},#352]",
            "ldp q24,q25,[{src},#384]",
            "ldp q26,q27,[{src},#416]",
            "ldp q28,q29,[{src},#448]",
            "ldp q30,q31,[{src},#480]",
            "svc #0",
            "stp q0,q1,[{dst},#0]",
            "stp q2,q3,[{dst},#32]",
            "stp q4,q5,[{dst},#64]",
            "stp q6,q7,[{dst},#96]",
            "stp q8,q9,[{dst},#128]",
            "stp q10,q11,[{dst},#160]",
            "stp q12,q13,[{dst},#192]",
            "stp q14,q15,[{dst},#224]",
            "stp q16,q17,[{dst},#256]",
            "stp q18,q19,[{dst},#288]",
            "stp q20,q21,[{dst},#320]",
            "stp q22,q23,[{dst},#352]",
            "stp q24,q25,[{dst},#384]",
            "stp q26,q27,[{dst},#416]",
            "stp q28,q29,[{dst},#448]",
            "stp q30,q31,[{dst},#480]",
            "mrs {word}, tpidr_el0","ldr {word},[{word}]",
            word=out(reg)word,src=in(reg)input.as_ptr(),dst=in(reg)output.as_mut_ptr(),
            in("x8")sumi_abi::SYS_YIELD,lateout("x0") _,
            out("v0") _,
            out("v1") _,
            out("v2") _,
            out("v3") _,
            out("v4") _,
            out("v5") _,
            out("v6") _,
            out("v7") _,
            out("v8") _,
            out("v9") _,
            out("v10") _,
            out("v11") _,
            out("v12") _,
            out("v13") _,
            out("v14") _,
            out("v15") _,
            out("v16") _,
            out("v17") _,
            out("v18") _,
            out("v19") _,
            out("v20") _,
            out("v21") _,
            out("v22") _,
            out("v23") _,
            out("v24") _,
            out("v25") _,
            out("v26") _,
            out("v27") _,
            out("v28") _,
            out("v29") _,
            out("v30") _,
            out("v31") _,
            options(nostack)
        );
    }
    word == seed && fpcr() == control && input == output
}
