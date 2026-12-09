/* cstack N: recurses through N MiB of its main stack, and prints `cstack N ok` (phase 7.5b
 * Task 4). A C program runs on the kernel's main stack, 8 MiB that fills in on touch
 * (invariant M10), not on a stack of its own. Each level has a 64 KiB `volatile` array, so
 * the probes `-fstack-clash-protection` puts in a large frame run (one touch a page, in
 * order), and each level checks that its array kept what it wrote, so a page that did not fill
 * in as it should shows. The fude-start boot runs it with 6. */
#include <stdio.h>
#include <stdlib.h>

#define FRAME (64 * 1024)
#define LEVELS_PER_MIB (1024 * 1024 / FRAME)

/* The levels still to go through below this one, plus this one if its array is intact. */
__attribute__((noinline)) static unsigned descend(unsigned levels, unsigned char seed)
{
	volatile unsigned char frame[FRAME];
	frame[0] = seed;
	frame[FRAME / 2] = (unsigned char)(seed + 1);
	frame[FRAME - 1] = (unsigned char)(seed + 2);
	unsigned below = levels > 1 ? descend(levels - 1, (unsigned char)(seed + 3)) : 0;
	int intact = frame[0] == seed && frame[FRAME / 2] == (unsigned char)(seed + 1) &&
		     frame[FRAME - 1] == (unsigned char)(seed + 2);
	return below + (intact ? 1 : 0);
}

int main(int argc, char **argv)
{
	/* 7 MiB at most: the stack is 8 MiB, and the start's own frames are above. */
	int mib = argc > 1 ? atoi(argv[1]) : 0;
	if (mib < 1 || mib > 7) {
		fprintf(stderr, "usage: cstack <1..7>  (MiB of stack to recurse through)\n");
		return 2;
	}
	unsigned levels = (unsigned)mib * LEVELS_PER_MIB;
	unsigned intact = descend(levels, 1);
	if (intact != levels) {
		fprintf(stderr, "cstack: %u of %u levels intact\n", intact, levels);
		return 1;
	}
	printf("cstack %d ok\n", mib);
	return 0;
}
