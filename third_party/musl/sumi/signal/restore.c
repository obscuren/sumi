/* Sumi: replaces src/signal/x86_64/restore.s, which issued rt_sigreturn with the
 * syscall instruction. A signal handler returns here, so the stack is not aligned
 * as at a call: the attribute realigns it before __sumi_syscall is called. A
 * signal frame cannot be returned through without the kernel, so if the hook comes
 * back (sumi-posix answers ENOSYS: Sumi sends no signals yet) the program stops
 * here rather than return into the frame. */
#include <features.h>
#include "syscall.h"

#ifdef __x86_64__
__attribute__((__force_align_arg_pointer__))
#endif
hidden void __restore_rt(void)
{
	__syscall(SYS_rt_sigreturn);
	__builtin_trap();
}

#ifdef __aarch64__
hidden void __restore(void) __attribute__((alias("__restore_rt")));
#endif
