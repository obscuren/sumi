/* relro.c: a store into a constant table of function pointers (phase 7.8). In a program TCC
 * links dynamic the table needs a relative relocation, so it lies in the RELRO run, which musl
 * makes read-only once the program is linked (the fude-tcc boot, `t10`); linked static it
 * needs none, and TCC puts it with the other constants, in read-only data (the
 * fude-tcc-static boot, `s5`). Either way the store must kill the program, and `relro:
 * stored` never be printed. `relro: storing` is printed and flushed just before the store, so
 * a boot tells the store's fault from any fault before it. */
#include <stdio.h>

static void hello(void)
{
}

static void (*const table[1])(void) = { hello };

int main(void)
{
	printf("relro: storing\n");
	fflush(stdout);
	*(void (*volatile *)(void))&table[0] = 0;
	printf("relro: stored\n");
	return 0;
}
