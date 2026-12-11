/* relro.c: a store into a constant table of function pointers (phase 7.8). In a program TCC
 * links dynamic the table needs a relative relocation, so it lies in the RELRO run, which musl
 * makes read-only once the program is linked: the store must kill the program (the fude-tcc
 * boot), and `relro: stored` never be printed. */
#include <stdio.h>

static void hello(void)
{
}

static void (*const table[1])(void) = { hello };

int main(void)
{
	*(void (*volatile *)(void))&table[0] = 0;
	printf("relro: stored\n");
	return 0;
}
