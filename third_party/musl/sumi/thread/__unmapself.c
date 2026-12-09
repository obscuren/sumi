/* Sumi: replaces src/thread/x86_64/__unmapself.s, which issued munmap and exit
 * with the syscall instruction on the stack it was unmapping. This is musl's
 * generic src/thread/__unmapself.c, unchanged but for this comment: it moves to a
 * small static stack first, then calls munmap and exit through __sumi_syscall
 * (syscall_arch.h), which needs a stack that stays mapped. */
#include "pthread_impl.h"
#include "atomic.h"
#include "syscall.h"
/* cheat and reuse CRTJMP macro from dynlink code */
#include "dynlink.h"

static void *unmap_base;
static size_t unmap_size;
static char shared_stack[256];

static void do_unmap()
{
	__syscall(SYS_munmap, unmap_base, unmap_size);
	__syscall(SYS_exit);
}

void __unmapself(void *base, size_t size)
{
	char *stack = shared_stack + sizeof shared_stack;
	stack -= (uintptr_t)stack % 16;
	unmap_base = base;
	unmap_size = size;
	CRTJMP(do_unmap, stack);
}
