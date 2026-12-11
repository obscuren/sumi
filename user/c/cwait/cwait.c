/* cwait: prints, waits for a sign, prints again (phase 7.8 Task 5; ruling 78-B9, pre-flight
 * amendment A3). The fude-code boot copies it into /tmp, starts the copy in the background,
 * and once its first line is there overwrites the copy's file in place with another program
 * (`chello`) and makes /tmp/go: the copy, running from a snapshot of its file, must go on
 * and print its own second line, not the new file's. Waiting for /tmp/go, not for a fixed
 * time, tells the order apart: the overwrite is done before the second line, whatever the
 * machine's speed. The fude-tcc boot does the same with this source compiled by TCC on Sumi
 * (Task 10: user/c/tcctest/wait.c is a link to this file, and the login image holds it as
 * /sys/share/test/tcc/wait.c).
 *
 * It prints `cwait: one` (flushed: its output is a file), then looks for /tmp/go every 50 ms
 * for at most 10 s: `cwait: two` and 0 when it is there, `cwait: no /tmp/go after 10 s` and 1
 * if it never comes. */
#include <stdio.h>
#include <time.h>
#include <unistd.h>

int main(void)
{
	printf("cwait: one\n");
	fflush(stdout);
	struct timespec step = { 0, 50 * 1000 * 1000 };
	for (int i = 0; i < 200; i++) {
		if (access("/tmp/go", F_OK) == 0) {
			printf("cwait: two\n");
			return 0;
		}
		nanosleep(&step, NULL);
	}
	printf("cwait: no /tmp/go after 10 s\n");
	return 1;
}
