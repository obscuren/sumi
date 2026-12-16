//! A stand-in for a run-time linker, for the kernel's tests of a program that names one
//! (`loader::tests::linker_gets_header_and_entry` and its neighbours): it checks what the
//! kernel entered it with, then jumps to the program, as a real linker does once it has
//! bound the program's libraries.
//!
//! It has an entry of its own and no runtime (no `sumi-rt` start, no heap, no stack use):
//! it touches no handle, so the program it jumps to still finds its bootstrap message, and
//! it changes neither `rsp` nor, on the way to the program, any register but `rax` and
//! `rcx`, which it leaves zero. The kernel's promise to a run-time linker is what it checks
//! (`sumi_abi::SYS_SPAWN`, invariant B15): `rsi` is the address of the program's ELF header
//! in memory, `rdx` the program's entry point, the stack pointer is the main stack's top (a
//! page boundary) and every other general-purpose register is 0.
//!
//! How it ends:
//!
//! - **entered as a linker** (`rsi` is not 0): 63 if a register other than `rsi`, `rdx` and
//!   `rsp` is not 0; 64 if `rsp` is not on a page boundary; 61 if the four bytes at `rsi`
//!   are not `\x7fELF`; 62 if `rdx` does not lie within 1 TiB (the most a program spans)
//!   above `rsi`; then, if the last byte of the header's padding (`e_ident[15]`, which
//!   nothing reads: a test stores a number there) is not 0, that number, without running
//!   the program; else it jumps to `rdx`, and the run ends as the program does.
//! - **entered as a plain program** (`rsi` is 0, as for every program without a linker): 70
//!   if `rdx` and every other register are 0 too and `rsp` is on a page boundary, else 71.
#![no_std]
#![no_main]

use core::arch::naked_asm;
use core::panic::PanicInfo;

/// Nothing here can panic; the handler is the language's requirement.
#[panic_handler]
fn panic(_: &PanicInfo) -> ! {
    loop {
        core::hint::spin_loop();
    }
}

/// The entry point: see the module docs.
///
/// # Safety
/// Only the kernel may jump here, once, at process start.
#[unsafe(naked)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn _start() -> ! {
    // ARM uses x1 and x2 for the ELF header and entry respectively.
    #[cfg(target_arch = "aarch64")]
    naked_asm!(
        ".irp n,3,4,5,6,7,8,9,10,11,12,13,14,15,16,17,18,19,20,21,22,23,24,25,26,27,28,29,30",
        "orr x0,x0,x\\n",".endr","mov x3,sp","and x3,x3,#4095",
        "cbnz x1,2f","orr x0,x0,x2","orr x0,x0,x3","cmp x0,#0",
        "mov x0,#70","cinc x0,x0,ne","b 9f",
        "2:","cmp x0,#0","mov x0,#63","b.ne 9f","mov x0,#64","cbnz x3,9f",
        "mov x0,#61","ldr w3,[x1]","mov w4,#0x457f","movk w4,#0x464c,lsl #16",
        "cmp w3,w4","b.ne 9f","mov x0,#62","sub x3,x2,x1","lsr x3,x3,#40","cbnz x3,9f",
        "ldrb w0,[x1,#15]","cbnz x0,9f","mov x4,xzr","br x2",
        "9:","mov x8,{exit}","svc #0","brk #0",exit=const sumi_abi::SYS_EXIT,
    );
    #[cfg(target_arch = "x86_64")]
    naked_asm!(
        // `rax`: every register that must be 0, or-ed together.
        "or rax, rdi",
        "or rax, rbx",
        "or rax, rcx",
        "or rax, rbp",
        "or rax, r8",
        "or rax, r9",
        "or rax, r10",
        "or rax, r11",
        "or rax, r12",
        "or rax, r13",
        "or rax, r14",
        "or rax, r15",
        "test rsi, rsi",
        "jnz 2f",
        // A plain program: `rdx` is 0 as well, and the stack's top is a page boundary.
        "or rax, rdx",
        "mov rcx, rsp",
        "and rcx, 0xfff",
        "or rax, rcx",
        "mov edi, 70",
        "test rax, rax",
        "jz 9f",
        "mov edi, 71",
        "jmp 9f",
        // A run-time linker.
        "2:",
        "mov edi, 63",
        "test rax, rax",
        "jnz 9f",
        "mov edi, 64",
        "test rsp, 0xfff",
        "jnz 9f",
        "mov edi, 61",
        "cmp dword ptr [rsi], 0x464c457f",
        "jne 9f",
        "mov edi, 62",
        "mov rax, rdx",
        "sub rax, rsi",
        "mov rcx, 0x10000000000",
        "cmp rax, rcx",
        "jae 9f",
        "movzx edi, byte ptr [rsi + 15]",
        "test edi, edi",
        "jnz 9f",
        // The program: `rdi` is 0 again, as are the two registers used above.
        "xor eax, eax",
        "xor ecx, ecx",
        "jmp rdx",
        // `exit(rdi)`.
        "9:",
        "mov eax, {exit}",
        "syscall",
        "ud2",
        exit = const sumi_abi::SYS_EXIT,
    )
}
