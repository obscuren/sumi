/* uset.c: a program linked against a library TCC made on Sumi (phase 7.8). The fude-tcc-libs
 * boot links it with `-L/tmp -lt` against `libt.so` (t.c), and runs it with LD_LIBRARY_PATH,
 * without it, and linked with an rpath. */
#include <stdio.h>

int t_value(void);

int main(void)
{
	printf("uset: t says %d\n", t_value());
	return 0;
}
