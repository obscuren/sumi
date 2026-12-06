//! User processes: loading programs, the system calls they make, and the checked copies
//! between user and kernel memory.

pub mod loader;
pub mod syscalls;
pub mod usercopy;

use crate::mm::vmm::AddressSpace;

/// The first userspace program (`user/init`), built by `cargo xtask` and embedded here.
pub static INIT_ELF: &[u8] = include_bytes!(env!("SUMI_INIT_ELF"));

/// A user process: an address space and a name. Its threads each hold an `Arc` to it, dropped
/// only when the thread is reaped (after it has exited and been switched out), so the address
/// space is freed only once no CR3 refers to it.
pub struct Process {
    /// Tags the process's `debug_write` output; also its threads' name.
    pub name: &'static str,
    pub space: AddressSpace,
}

#[cfg(feature = "ktest")]
mod tests {
    use alloc::sync::Arc;

    use sumi_abi::{SYS_DEBUG_WRITE, SYS_EXIT, SYS_YIELD};
    use x86_64::structures::paging::PageTableFlags;
    use x86_64::{PhysAddr, VirtAddr};

    use super::*;
    use crate::boot;
    use crate::ktest::ktest;
    use crate::mm::pmm;
    use crate::{sched, time};

    /// Where the test programs below are copied, and a user-readable data page after them.
    const CODE: u64 = 0x40_0000;
    const FLAG: u64 = 0x40_1000;

    // Tiny ring-3 programs: assembled into kernel rodata (never executed there), copied to CODE
    // and entered there. They use no stack and only absolute addresses.
    core::arch::global_asm!(
        ".pushsection .rodata.sumi_user_tests, \"a\"",
        // Spins until the kernel sets the byte at FLAG, then exits with 7.
        "sumi_user_spin:",
        "1: cmp byte ptr [{flag}], 0",
        "   je 1b",
        "   mov eax, {exit}",
        "   mov edi, 7",
        "   syscall",
        "   ud2",
        "sumi_user_spin_end:",
        // Checks the system call ABI; exits with 0, or with the number of the failed check.
        "sumi_user_abi:",
        "   mov rdi, 0x11",
        "   mov rsi, 0x12",
        "   mov rdx, 0x13",
        "   mov r10, 0x14",
        "   mov r8, 0x15",
        "   mov r9, 0x16",
        "   mov rbx, 0x17",
        "   mov rbp, 0x18",
        "   mov r12, 0x19",
        "   mov r13, 0x1a",
        "   mov r14, 0x1b",
        "   mov r15, 0x1c",
        "   mov eax, {yield_}",
        "   syscall",
        "   mov ecx, 1",
        "   test rax, rax",
        "   jnz 9f",
        "   mov ecx, 2",
        "   cmp rdi, 0x11",
        "   jne 9f",
        "   cmp rsi, 0x12",
        "   jne 9f",
        "   cmp rdx, 0x13",
        "   jne 9f",
        "   cmp r10, 0x14",
        "   jne 9f",
        "   cmp r8, 0x15",
        "   jne 9f",
        "   cmp r9, 0x16",
        "   jne 9f",
        "   mov ecx, 3",
        "   cmp rbx, 0x17",
        "   jne 9f",
        "   cmp rbp, 0x18",
        "   jne 9f",
        "   cmp r12, 0x19",
        "   jne 9f",
        "   cmp r13, 0x1a",
        "   jne 9f",
        "   cmp r14, 0x1b",
        "   jne 9f",
        "   cmp r15, 0x1c",
        "   jne 9f",
        // Unknown call number → BadSyscall (-1).
        "   mov eax, 999",
        "   syscall",
        "   mov ecx, 4",
        "   cmp rax, -1",
        "   jne 9f",
        // A kernel pointer → Fault (-2).
        "   mov eax, {write}",
        "   movabs rdi, 0xffff800000000000",
        "   mov esi, 8",
        "   syscall",
        "   mov ecx, 5",
        "   cmp rax, -2",
        "   jne 9f",
        // Too long → Invalid (-3).
        "   mov eax, {write}",
        "   mov edi, {flag}",
        "   mov esi, 4097",
        "   syscall",
        "   mov ecx, 6",
        "   cmp rax, -3",
        "   jne 9f",
        // Readable user memory (the kernel put "abi ok" at FLAG) → len.
        "   mov eax, {write}",
        "   mov edi, {flag}",
        "   mov esi, 6",
        "   syscall",
        "   mov ecx, 7",
        "   cmp rax, 6",
        "   jne 9f",
        "   xor ecx, ecx",
        "9: mov eax, {exit}",
        "   mov edi, ecx",
        "   syscall",
        "   ud2",
        "sumi_user_abi_end:",
        ".popsection",
        flag = const FLAG,
        exit = const SYS_EXIT,
        yield_ = const SYS_YIELD,
        write = const SYS_DEBUG_WRITE,
    );

    unsafe extern "C" {
        static sumi_user_spin: u8;
        static sumi_user_spin_end: u8;
        static sumi_user_abi: u8;
        static sumi_user_abi_end: u8;
    }

    fn bytes(start: *const u8, end: *const u8) -> &'static [u8] {
        // SAFETY: both symbols bracket one program in the read-only section above.
        unsafe { core::slice::from_raw_parts(start, end.offset_from(start) as usize) }
    }

    /// Maps a fresh frame holding `contents` (zero-filled after it) at `va`; returns the frame.
    fn map_page(
        space: &mut AddressSpace,
        va: u64,
        contents: &[u8],
        flags: PageTableFlags,
    ) -> PhysAddr {
        assert!(contents.len() <= 4096);
        let frame = pmm::alloc_frame().expect("a frame");
        let dst = (boot::hhdm_offset() + frame.as_u64()) as *mut u8;
        // SAFETY: the frame was just allocated (we own it) and the HHDM maps all 4096 bytes;
        // `contents` is kernel memory distinct from it.
        unsafe {
            core::ptr::write_bytes(dst, 0, 4096);
            core::ptr::copy_nonoverlapping(contents.as_ptr(), dst, contents.len());
        }
        space.map(VirtAddr::new(va), frame, flags).expect("map");
        frame
    }

    /// Starts a user thread running `code` at CODE, with a read-only user page at FLAG that
    /// starts with `data`; returns the thread and FLAG's frame (which the kernel may write
    /// through the HHDM).
    fn spawn_code(code: &[u8], data: &[u8]) -> (sched::ThreadId, PhysAddr) {
        let mut space = AddressSpace::new_user();
        let user = PageTableFlags::PRESENT | PageTableFlags::USER_ACCESSIBLE;
        map_page(&mut space, CODE, code, user);
        let flag = map_page(&mut space, FLAG, data, user | PageTableFlags::NO_EXECUTE);
        let process = Arc::new(Process {
            name: "asm-test",
            space,
        });
        // The programs use no stack; give them an unmapped stack pointer.
        (sched::spawn_user(process, CODE, FLAG + 0x10_0000), flag)
    }

    ktest!(user_thread_is_preempted_and_resumed, {
        // SAFETY: taking the addresses of linker symbols.
        let code = bytes(&raw const sumi_user_spin, &raw const sumi_user_spin_end);
        let (id, flag) = spawn_code(code, &[]);
        // The spinner never enters the kernel by itself, so this thread runs again only when
        // the timer preempts it in ring 3 (trap path with swapgs, switch to the kernel address
        // space), and the spinner only gets back to ring 3 through the trap path's iretq.
        let start = time::ticks();
        while time::ticks() - start < 10 {
            sched::yield_now();
        }
        // SAFETY: the flag frame is mapped in the spinner's space, which it only reads.
        unsafe { ((boot::hhdm_offset() + flag.as_u64()) as *mut u8).write_volatile(1) };
        assert_eq!(sched::join(id), 7);
    });

    ktest!(syscall_abi_preserves_registers, {
        // SAFETY: taking the addresses of linker symbols.
        let code = bytes(&raw const sumi_user_abi, &raw const sumi_user_abi_end);
        let mut exit = None;
        let log = crate::klog::capture(|| {
            let (id, _) = spawn_code(code, b"abi ok");
            exit = Some(sched::join(id));
        });
        assert_eq!(exit, Some(0), "exit code = number of the failed check");
        assert_eq!(log, "asm-test abi ok\n");
    });
}
