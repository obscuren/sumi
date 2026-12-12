/* relro_libc.c: a store into a constant of musl's libc.a that needs relocating (phase 7.6, TCC
 * patch 7). musl defines `FILE *const stdout = &__stdout_FILE;` in its own section,
 * `.data.rel.ro.stdout`, which clang marks writable; TCC laid such sections out as plain data,
 * so a static program could change them for its whole life. With patch 7 they lie in the RELRO
 * run, which the static program's own start makes read-only before `main`: the store must kill
 * the program (the fude-tcc-static boot, `s7`), and `relro_libc: stored` never be printed. The
 * store writes the value already there, so a store that went through changes nothing else.
 * `relro_libc: storing` is printed and flushed just before it, so a boot tells the store's
 * fault from any fault before it. */
#include <stdio.h>

int main(void)
{
	FILE *same = stdout;

	printf("relro_libc: storing\n");
	fflush(stdout);
	*(FILE *volatile *)&stdout = same;
	printf("relro_libc: stored\n");
	return 0;
}
