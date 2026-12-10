/* libgreet: the test library of phase 7.7 Task 7, the first library a program on Sumi
 * loads beside the C library. `cgreet` is linked against it; the fude-libs boot runs it. */
#ifndef GREET_H
#define GREET_H

/* Which build of the library this is: "first" (/sys/lib/libgreet.so), or "second"
 * (/sys/lib/second/libgreet.so, the same source with -DGREET_SECOND). */
const char *greet_name(void);

int greet_add(int a, int b);

/* The library's functions as a table: constant and full of pointers, so the linker puts it
 * in the part of the library's data that musl's run-time linker makes read-only once it
 * has relocated it (RELRO). */
struct greet_table {
	const char *(*name)(void);
	int (*add)(int, int);
};

/* Where the table is in the library's own memory: an address inside its RELRO part. */
const struct greet_table *greet_relro(void);

#endif
