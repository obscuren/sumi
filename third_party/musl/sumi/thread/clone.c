/* Sumi: replaces src/thread/x86_64/clone.s, which issued clone with the syscall
 * instruction and ran func on the new stack in the child. A call cannot return
 * twice, so this hands the request to __sumi_syscall and returns its answer: a
 * new thread's id, or -errno (sumi-posix answers ENOSYS until threads come, over
 * thread_create, which will need func and arg and so a new __clone). The hook
 * never answers 0, the child's return, which no call can give; 0 is refused. */
#define _GNU_SOURCE
#include <errno.h>
#include <sched.h>
#include <stdarg.h>
#include "pthread_impl.h"
#include "syscall.h"

int __clone(int (*func)(void *), void *stack, int flags, void *arg, ...)
{
	pid_t *ptid = 0, *ctid = 0;
	void *tls = 0;
	long r;
	/* The callers pass ptid, tls and ctid only with these flags (pthread_create,
	 * clone); posix_spawn passes none, and reading them then would be undefined. */
	if (flags & (CLONE_PARENT_SETTID|CLONE_SETTLS|CLONE_CHILD_SETTID|CLONE_CHILD_CLEARTID)) {
		va_list ap;
		va_start(ap, arg);
		ptid = va_arg(ap, pid_t *);
		tls = va_arg(ap, void *);
		ctid = va_arg(ap, pid_t *);
		va_end(ap);
	}
	r = __syscall(SYS_clone, flags, stack, ptid, ctid, tls);
	return r ? r : -ENOSYS;
}
