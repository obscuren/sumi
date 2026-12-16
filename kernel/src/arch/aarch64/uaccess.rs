//! EL0-permission accesses with precisely bounded fault recovery. LDTR/STTR
//! perform the checks even when the kernel could access a page directly.
use core::arch::global_asm;
use sumi_abi::Error;
#[derive(Debug, PartialEq, Eq)]
pub struct Fault;
impl From<Fault> for Error {
    fn from(_: Fault) -> Self {
        Error::Fault
    }
}
fn check(address: u64, len: usize) -> Result<(), Fault> {
    if len == 0
        || address
            .checked_add(len as u64)
            .is_some_and(|end| end <= sumi_elf::USER_TOP)
    {
        Ok(())
    } else {
        Err(Fault)
    }
}
global_asm!(
    r#"
.global sumi_copy_in,sumi_copy_out,sumi_read_word
.global sumi_ld_byte,sumi_st_byte,sumi_ld_word,sumi_copy_fault
sumi_copy_in:
    cbz x2, 2f
sumi_ld_byte:
    ldtrb w3,[x1]
    strb w3,[x0],#1
    add x1,x1,#1
    subs x2,x2,#1
    b.ne sumi_ld_byte
2:  mov x0,xzr
    ret
sumi_copy_out:
    cbz x2, 2f
1:  ldrb w3,[x1],#1
sumi_st_byte:
    sttrb w3,[x0]
    add x0,x0,#1
    subs x2,x2,#1
    b.ne 1b
2:  mov x0,xzr
    ret
sumi_read_word:
sumi_ld_word:
    ldtr w0,[x0]
    ret
sumi_copy_fault:
    mov x0,#-1
    ret
"#
);
unsafe extern "C" {
    fn sumi_copy_in(dst: *mut u8, src: u64, len: usize) -> u64;
    fn sumi_copy_out(dst: u64, src: *const u8, len: usize) -> u64;
    fn sumi_read_word(addr: u64) -> u64;
    static sumi_ld_byte: u8;
    static sumi_st_byte: u8;
    static sumi_ld_word: u8;
    static sumi_copy_fault: u8;
}
pub(super) fn fixup(pc: u64, esr: u64, far: u64) -> Option<u64> {
    if esr >> 26 != 0x25
        || esr & 0x480 != 0
        || far >= sumi_elf::USER_TOP
        || !matches!(esr & 63, 4..=15)
    {
        return None;
    }
    if ![
        &raw const sumi_ld_byte,
        &raw const sumi_st_byte,
        &raw const sumi_ld_word,
    ]
    .contains(&(pc as *const u8))
    {
        return None;
    }
    #[cfg(feature = "ktest")]
    FIXUPS.fetch_add(1, core::sync::atomic::Ordering::Relaxed);
    Some((&raw const sumi_copy_fault) as u64)
}
/// # Safety
/// dst is valid and exclusively writable for len bytes.
pub unsafe fn copy_in(dst: *mut u8, src: u64, len: usize) -> Result<(), Fault> {
    check(src, len)?;
    if unsafe { sumi_copy_in(dst, src, len) } == 0 {
        Ok(())
    } else {
        Err(Fault)
    }
}
/// # Safety
/// src is valid for len readable kernel bytes.
pub unsafe fn copy_out(dst: u64, src: *const u8, len: usize) -> Result<(), Fault> {
    check(dst, len)?;
    if unsafe { sumi_copy_out(dst, src, len) } == 0 {
        Ok(())
    } else {
        Err(Fault)
    }
}
pub fn read_u32(addr: u64) -> Result<u32, Fault> {
    check(addr, 4)?;
    if addr & 3 != 0 {
        return Err(Fault);
    }
    u32::try_from(unsafe { sumi_read_word(addr) }).map_err(|_| Fault)
}

#[cfg(feature = "ktest")]
static FIXUPS: core::sync::atomic::AtomicUsize = core::sync::atomic::AtomicUsize::new(0);
#[cfg(feature = "ktest")]
pub fn fixups() -> usize {
    FIXUPS.load(core::sync::atomic::Ordering::Relaxed)
}

#[cfg(feature = "ktest")]
mod tests {
    use super::*;
    use crate::arch::{
        interrupts,
        vm::{PageTableFlags, VirtAddr},
    };
    use crate::boot;
    use crate::ktest::ktest;
    use crate::mm::vmm::{self, AddressSpace};
    use crate::object::job::Job;
    use sumi_elf::USER_TOP;
    include!("../uaccess_tests.rs");

    ktest!(fixup_only_for_ordinary_user_faults, {
        let site = (&raw const sumi_ld_byte) as u64;
        let abort = (0x25 << 26) | 7;
        for pc in [
            site,
            (&raw const sumi_st_byte) as u64,
            (&raw const sumi_ld_word) as u64,
        ] {
            assert_eq!(
                fixup(pc, abort, 0x1000),
                Some((&raw const sumi_copy_fault) as u64)
            );
            assert_eq!(fixup(pc, abort, USER_TOP), None);
            for esr in [
                abort | (1 << 10),
                abort | (1 << 7),
                0x24 << 26 | 7,
                0x25 << 26 | 0x10,
            ] {
                assert_eq!(fixup(pc, esr, 0x1000), None);
            }
        }
        assert_eq!(fixup(site + 4, abort, 0x1000), None);
    });

    ktest!(should_panic(expected="FAR=10000000") kernel_fault_outside_uaccess_still_panics,{
        // Deliberately fault outside the registered EL0 access instructions.
        unsafe{core::ptr::read_volatile(0x1000_0000 as *const u64)};
    });
    ktest!(should_panic(expected="FAR=ffffdffffffff000") uaccess_fault_above_user_top_panics,{
        let hole=0xffff_dfff_ffff_f000;
        assert!(vmm::kernel().lock().translate(VirtAddr::new(hole)).is_none());
        let mut buf=[0u8;8];
        // Bypass the range check deliberately. The exception must be fatal.
        unsafe{sumi_copy_in(buf.as_mut_ptr(),hole,buf.len())};
    });
}
