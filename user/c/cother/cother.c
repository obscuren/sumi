/* cother: a dynamic C program that names a run-time linker Sumi does not have (phase 7.7
 * Task 9). It is linked with --dynamic-linker=/sys/lib/ld-other.so.1 and installed at
 * /sys/share/test/cother, outside bin/ (the build's checks of bin/ refuse such a file).
 *
 * It is never meant to run: Fude (std's Command) reads its PT_INTERP, compares it with the
 * one path Sumi has and refuses to start it, saying "its run-time linker is
 * /sys/lib/ld-other.so.1; Sumi has only /sys/lib/ld-musl-x86_64.so.1". The fude-libs boot
 * starts it and expects that line and a failed exit code. If it ever did run, it would say
 * so, and the boot would fail on the missing error line. */
#include <stdio.h>

int main(void)
{
	puts("cother: started, but its run-time linker is not Sumi's");
	return 0;
}
