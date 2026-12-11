/* hello.c: the first program TCC compiles (phase 7.8). xtask's `tcc::check` links it with the
 * Mac's build of TCC and runs the dynamic program's layout check on it; the fude-tcc boot
 * compiles and runs it on Sumi. A thread-local variable, as `chello` has: right only if musl
 * found PT_TLS through the program's headers (and, linked static, if it still reads 9 after
 * the RELRO run is protected). */
#include <stdio.h>

static _Thread_local int tls = 9;

int main(int argc, char **argv)
{
	printf("hello from tcc: argc %d argv[1] %s tls %d\n", argc, argc > 1 ? argv[1] : "-", tls);
	return 0;
}
