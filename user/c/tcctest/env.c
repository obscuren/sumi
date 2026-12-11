/* env.c: a program that reads data libc.so defines (phase 7.8, ruling 78-D12). `environ`
 * and `stdout` are objects of libc.so; a compiler that wrote a fixed-address program would
 * reach them through copy relocations (R_X86_64_COPY). xtask's `tcc::check` asserts that TCC's
 * output is position-independent (ET_DYN) and holds none. */
#include <stdio.h>

/* POSIX's declaration: musl's <unistd.h> has it only with _GNU_SOURCE or _BSD_SOURCE. */
extern char **environ;

int main(void)
{
	fprintf(stdout, "env: %s\n", environ[0] ? environ[0] : "(none)");
	return 0;
}
