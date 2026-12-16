/* Sumi: replaces src/process/x86_64/vfork.s, which issued vfork with the syscall
 * instruction. vfork cannot be made through a call (the child would run in its
 * parent's frame), so, as musl's generic src/process/vfork.c does, this asks for
 * fork, through __sumi_syscall (syscall_arch.h); sumi-posix answers ENOSYS until
 * processes can be forked. */
#define _GNU_SOURCE
#include <unistd.h>
#include "syscall.h"

pid_t vfork(void)
{
#ifdef SYS_fork
	return __syscall_ret(__syscall(SYS_fork));
#else
	return __syscall_ret(__syscall(SYS_clone, 17, 0, 0, 0, 0));
#endif
}
