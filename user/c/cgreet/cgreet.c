/* cgreet: a C program with a library of its own (phase 7.7 Task 7). It is linked against
 * libgreet.so, which musl's run-time linker (in /sys/lib/libc.so) finds, maps and
 * relocates before main runs. The fude-libs boot runs it:
 *
 *   cgreet              what the library says, and who runs it
 *   cgreet dlopen       the library opened again by name and by path: one library
 *   cgreet load PATH…   each library opened by its path, in turn (phase 7.7 Task 8):
 *                       what it says its name is, or why it was not loaded
 *   cgreet dlopen-path FILE  FILE opened by its path beside the program's own library
 *                       (phase 7.8 Task 6): what it says its name is, or "failed" and
 *                       musl's reason
 *   cgreet text         asks for write on code and constants, each way there is: refused
 *   cgreet smash WHAT   does what must not go through; the kernel ends it there
 *                       (writes: relro, its own constant table; librelro, the
 *                        library's; text, the library's code. shadow: runs code it
 *                        wrote itself, see below)
 */
#include <dlfcn.h>
#include <errno.h>
#include <fcntl.h>
#include <stdint.h>
#include <stdio.h>
#include <string.h>
#include <sys/mman.h>
#include <unistd.h>

#include "../greet/greet.h"

#define PAGE 4096

/* A constant table of pointers of the program's own: in its RELRO part, which musl's
 * linker makes read-only before main. */
static const char *(*const own_table[])(void) = { greet_name };

/* The page that holds `p`. */
static void *page_of(const void *p)
{
	return (void *)((uintptr_t)p & ~(uintptr_t)(PAGE - 1));
}

/* What mprotect(page, read and write) answers: 0, or its errno. */
static int unlock(void *page)
{
	return mprotect(page, PAGE, PROT_READ | PROT_WRITE) ? errno : 0;
}

/* What an mmap answers: 0 if it mapped, or its errno. */
static int mapped(void *p)
{
	return p == MAP_FAILED ? errno : 0;
}

/* Asks for write on memory that must never be written, each way a program can ask, and
 * prints each answer (an errno; 0 would be a yes). */
static int text(void)
{
	/* The library's code (through the library's own table: its true address), the C
	 * library's, and the program's own. */
	void *lib = page_of((void *)greet_relro()->add);
	void *libc = page_of(dlsym(RTLD_DEFAULT, "printf"));
	void *own = page_of((void *)text);
	int rw = PROT_READ | PROT_WRITE;
	int fd = open("/sys/lib/libgreet.so", O_RDONLY);
	if (fd < 0) {
		perror("cgreet: /sys/lib/libgreet.so");
		return 1;
	}
	/* Each answer in turn (an errno is the last call's). */
	int e[10], n = 0;
	e[n++] = unlock(lib);
	e[n++] = unlock(libc);
	e[n++] = unlock(own);
	e[n++] = mprotect(lib, PAGE, rw | PROT_EXEC) ? errno : 0;
	/* A new mapping in place of the C library's code or the program's: they are no
	 * mapping of this program's making. */
	e[n++] = mapped(mmap(libc, PAGE, rw, MAP_PRIVATE | MAP_FIXED | MAP_ANONYMOUS, -1, 0));
	e[n++] = mapped(mmap(own, PAGE, rw, MAP_PRIVATE | MAP_FIXED | MAP_ANONYMOUS, -1, 0));
	/* The library's file itself, to write: in place of its code, and anywhere. */
	e[n++] = mapped(mmap(lib, PAGE, rw, MAP_SHARED | MAP_FIXED, fd, 0));
	e[n++] = mapped(mmap(0, PAGE, rw, MAP_SHARED, fd, 0));
	/* Memory to write and to run, and fresh memory to run. */
	e[n++] = mapped(mmap(0, PAGE, rw | PROT_EXEC, MAP_PRIVATE | MAP_ANONYMOUS, -1, 0));
	e[n++] = mapped(mmap(0, PAGE, PROT_READ | PROT_EXEC, MAP_PRIVATE | MAP_ANONYMOUS, -1, 0));
	printf("cgreet: text mprotect %d %d %d %d fixed %d %d shared %d %d wx %d %d", e[0], e[1],
	       e[2], e[3], e[4], e[5], e[6], e[7], e[8], e[9]);
	/* And the library still runs. */
	printf(" still %s\n", greet_name());
	return 0;
}

/* Writes a word at `p`, which the compiler is not to see through. */
static void poke(void *p)
{
	void *volatile at = p;
	*(void *volatile *)at = 0;
}

static int smash(const char *what)
{
	if (!strcmp(what, "relro")) {
		poke((void *)own_table);
	} else if (!strcmp(what, "librelro")) {
		poke((void *)greet_relro());
	} else if (!strcmp(what, "text")) {
		void *code = (void *)greet_relro()->add;
		/* Refused (see text()); the write that follows faults all the same. */
		unlock(page_of(code));
		poke(code);
	} else if (!strcmp(what, "shadow")) {
		/* The library's span is this program's own reservation, so a fixed mapping
		 * may go there: fresh memory of this process's alone in place of the code
		 * page. It can be written, so it can never be run. To show both, real code
		 * goes into it, where the library's function was: `mov $42, %eax; ret`. The
		 * write lands (said on stdout); the call must fault at its first byte. Were
		 * the page run, the call would return and the program end with 42.
		 * The library's file, and every other process that runs it, sees nothing. */
#ifdef __aarch64__
        /* mov w0,#42; ret */
        static const unsigned char forty_two[] = { 0x40, 0x05, 0x80, 0x52, 0xc0, 0x03, 0x5f, 0xd6 };
#else
        static const unsigned char forty_two[] = { 0xb8, 0x2a, 0x00, 0x00, 0x00, 0xc3 };
#endif
		/* Asked before the mapping: greet_relro() is code of that page too. */
		int (*add)(int, int) = greet_relro()->add;
		unsigned char *volatile code = (unsigned char *)add;
		void *page = page_of(code);
		if ((uintptr_t)code - (uintptr_t)page > PAGE - sizeof forty_two) {
			fprintf(stderr, "cgreet: shadow: the function crosses its page\n");
			return 3;
		}
		if (mmap(page, PAGE, PROT_READ | PROT_WRITE, MAP_PRIVATE | MAP_FIXED | MAP_ANONYMOUS, -1, 0) == MAP_FAILED) {
			perror("cgreet: shadow");
			return 1;
		}
		for (size_t i = 0; i < sizeof forty_two; i++)
			code[i] = forty_two[i];
		if (memcmp(code, forty_two, sizeof forty_two)) {
			fprintf(stderr, "cgreet: shadow: the bytes are not there\n");
			return 4;
		}
		printf("cgreet: shadow written\n");
		fflush(stdout);
		return add(2, 3);
	} else {
		fprintf(stderr, "cgreet: smash what?\n");
		return 2;
	}
	/* Not reached: the write is a fault. */
	printf("cgreet: %s written\n", what);
	return 0;
}

int main(int argc, char **argv)
{
	if (argc > 2 && !strcmp(argv[1], "smash"))
		return smash(argv[2]);
	if (argc > 1 && !strcmp(argv[1], "text"))
		return text();
	if (argc > 1 && !strcmp(argv[1], "dlopen")) {
		/* By name (found among the loaded libraries) and by path (the file is
		 * opened, and its st_dev and st_ino name a library already loaded). */
		void *by_name = dlopen("libgreet.so", RTLD_NOW);
		void *by_path = dlopen("/sys/lib/libgreet.so", RTLD_NOW);
		if (!by_name || !by_path) {
			fprintf(stderr, "cgreet: dlopen: %s\n", dlerror());
			return 1;
		}
		const char *(*name)(void) = (const char *(*)(void))dlsym(by_path, "greet_name");
		printf("cgreet: dlopen %s same %d\n", name ? name() : "-", by_name == by_path);
		return 0;
	}
	if (argc > 2 && !strcmp(argv[1], "dlopen-path")) {
		/* The file by its path, beside the library the program was linked with (phase
		 * 7.8 Task 6): another file, so another library, whose name says which build
		 * it is; or a word that it could not be loaded, with musl's reason (so a boot
		 * tells the execute bit's refusal from any other failure). */
		void *lib = dlopen(argv[2], RTLD_NOW | RTLD_LOCAL);
		if (!lib) {
			printf("cgreet: dlopen-path failed: %s\n", dlerror());
			return 1;
		}
		const char *(*name)(void) = (const char *(*)(void))dlsym(lib, "greet_name");
		if (!name) {
			printf("cgreet: dlopen-path failed: no greet_name\n");
			return 1;
		}
		printf("cgreet: dlopen-path %s\n", name());
		return 0;
	}
	if (argc > 2 && !strcmp(argv[1], "load")) {
		/* Each path in turn: a library of its own found there says its name; one
		 * that cannot be loaded leaves musl's reason. How many were not loaded. */
		int refused = 0;
		for (int i = 2; i < argc; i++) {
			void *lib = dlopen(argv[i], RTLD_NOW | RTLD_LOCAL);
			if (!lib) {
				printf("cgreet: load %s: %s\n", argv[i], dlerror());
				refused++;
				continue;
			}
			const char *(*name)(void) = (const char *(*)(void))dlsym(lib, "greet_name");
			printf("cgreet: load %s: %s\n", argv[i], name ? name() : "-");
		}
		return refused;
	}
	printf("cgreet: %s %d uid %d\n", own_table[0](), greet_add(2, 3), (int)getuid());
	return 0;
}
