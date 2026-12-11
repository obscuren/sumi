/* libgreet (see greet.h). Built twice: as /sys/lib/libgreet.so, and with -DGREET_SECOND as
 * /sys/lib/second/libgreet.so, which LD_LIBRARY_PATH puts in the first one's place. */
#include "greet.h"

const char *greet_name(void)
{
#ifdef GREET_SECOND
	return "second";
#else
	return "first";
#endif
}

int greet_add(int a, int b)
{
	return a + b;
}

static const struct greet_table table = { greet_name, greet_add };

const struct greet_table *greet_relro(void)
{
	return &table;
}
