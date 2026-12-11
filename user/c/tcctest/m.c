/* m.c: a program linked with `-lm` (phase 7.8 Task 11). musl's `libm.a` is an empty archive
 * (the functions are in the C library), so `-lm` finds it and nothing is missing, linked static
 * and dynamic. `./m 16` prints `m: 4`. */
#include <math.h>
#include <stdio.h>
#include <stdlib.h>

int main(int argc, char **argv)
{
	if (argc < 2)
		return 2;
	printf("m: %g\n", sqrt(atof(argv[1])));
	return 0;
}
