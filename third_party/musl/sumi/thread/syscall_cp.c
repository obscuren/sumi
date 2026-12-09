/* Sumi: replaces src/thread/x86_64/syscall_cp.s, which issued the system call
 * itself between the labels __cp_begin and __cp_end, so that pthread_cancel's
 * signal handler could tell a thread blocked at a cancellation point and send it
 * to __cp_cancel. Here the call goes through __sumi_syscall (syscall_arch.h). A
 * pending cancel is still seen before the call starts, as before. Sumi sends no
 * signals, so that handler never runs; __cp_begin and __cp_end mark an empty
 * range, and __cp_cancel only goes to __cancel, as the label did. */
#include <features.h>
#include "syscall.h"

hidden long __cancel(void);

hidden const char __cp_begin[1] = { 0 };
extern hidden const char __cp_end[1] __attribute__((__alias__("__cp_begin")));

hidden long __cp_cancel(void)
{
	return __cancel();
}

hidden long __syscall_cp_asm(volatile int *cancel, syscall_arg_t nr,
                             syscall_arg_t u, syscall_arg_t v, syscall_arg_t w,
                             syscall_arg_t x, syscall_arg_t y, syscall_arg_t z)
{
	if (*cancel) return __cancel();
	return __syscall(nr, u, v, w, x, y, z);
}
