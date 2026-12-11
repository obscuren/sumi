/* dl.c: loads the library its first argument names with dlopen and calls its t_value (phase
 * 7.8). The fude-tcc-libs boot runs it on `libt.so` (t.c) in /tmp, with the library's execute
 * bit and without it. */
#include <dlfcn.h>
#include <stdio.h>

int main(int argc, char **argv)
{
	void *library = argc > 1 ? dlopen(argv[1], RTLD_NOW) : NULL;
	int (*value)(void) = library ? (int (*)(void))dlsym(library, "t_value") : NULL;
	if (!value) {
		printf("dl: cannot load: %s\n", argc > 1 ? dlerror() : "no library named");
		return 1;
	}
	printf("dl: t says %d\n", value());
	return 0;
}
