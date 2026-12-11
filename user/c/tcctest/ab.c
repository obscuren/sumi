/* ab.c: a program linked static against an archive TCC made (phase 7.8 Task 11): `-L. -lab`
 * finds `libab.a`, `a.c` and `b.c` compiled with `tcc -c` and archived with `tcc -ar`. It
 * prints `ab: 3`. */
#include <stdio.h>

int a_value(void);
int b_value(void);

int main(void)
{
	printf("ab: %d\n", a_value() + b_value());
	return 0;
}
