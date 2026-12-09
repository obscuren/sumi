/* Sumi: replaces src/thread/x86_64/__set_thread_area.s, which issued
 * arch_prctl(ARCH_SET_FS, p) with the syscall instruction. The same call now goes
 * through __sumi_syscall (syscall_arch.h). It runs before the thread pointer is set,
 * so it touches no errno: the answer (0 or -errno) is returned as is, as before. */
#include "pthread_impl.h"
#include "syscall.h"

#define ARCH_SET_FS 0x1002

int __set_thread_area(void *p)
{
	return __syscall(SYS_arch_prctl, ARCH_SET_FS, p);
}
