/* chello: the first C program on Sumi (plan 7.5 Task 2), on musl over sumi-posix.
 *
 * It uses what a C program's start and its first calls need: the arguments, stdio to a
 * stream, a thread-local variable (musl's static TLS from PT_TLS), a file read through
 * fopen, a large malloc (mmap and munmap), a file written, and an exit code. The fude boot
 * runs it and checks each.
 *
 * It is built twice (phase 7.7 Task 6): `chello` is a dynamic program, the first on Sumi,
 * which holds no C library and runs on /sys/lib/libc.so, and `chello-static` holds musl and
 * sumi-posix itself, as every C program did before. The fude-libs boot runs both.
 *
 * `chello hold` waits two seconds before it ends, after /tmp/c.out is written: the fude-libs
 * boot reads the session's memory while it runs (phase 7.7 Task 10). */
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <unistd.h>

/* Initialised thread-local storage: right only if musl found PT_TLS through AT_PHDR (not
 * static, so the compiler keeps it in .tdata). */
_Thread_local int tls_seed = 7;

int main(int argc, char **argv)
{
	tls_seed += argc;
	printf("chello  argc %d argv[1] %s tls %d\n", argc, argc > 1 ? argv[1] : "-", tls_seed);

	/* A file of /boot, read through stdio. */
	FILE *conf = fopen("/boot/etc/console.conf", "r");
	if (!conf) {
		perror("chello: /boot/etc/console.conf");
		return 1;
	}
	char line[128];
	int lines = 0;
	while (fgets(line, sizeof line, conf))
		lines++;
	fclose(conf);

	/* Memory past mallocng's small classes: its own mapping, given back by free. */
	size_t big = 4 << 20;
	unsigned char *block = malloc(big);
	if (!block) {
		perror("chello: malloc");
		return 1;
	}
	memset(block, 0x5a, big);
	unsigned sum = block[0] + block[big - 1];
	free(block);

	/* A file written, in the working directory's terms. */
	FILE *out = fopen("/tmp/c.out", "w");
	if (!out) {
		perror("chello: /tmp/c.out");
		return 1;
	}
	fprintf(out, "chello wrote this; console.conf %s; sum %u\n", lines > 0 ? "read" : "empty", sum);
	fclose(out);

	/* The boot reads the session's memory in this wait. */
	if (argc > 1 && strcmp(argv[1], "hold") == 0)
		sleep(2);

	return 3;
}
