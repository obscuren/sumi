/* tz.c: a C program's local time (phase 7.6 Task 3, spec 5.3). musl's `localtime` reads the
 * TZ rule the session gives (`logind` sets it from console.conf's `timezone`), so this prints
 * the hour and the zone's name that the `date` tool prints for the same moment: `14 CET`.
 * The fude-tools boot compiles it on Sumi and compares the two. With an argument, the instant
 * (seconds since 1970) in place of now: `date -d @N` prints the same instant. */
#include <stdio.h>
#include <stdlib.h>
#include <time.h>

int main(int argc, char **argv)
{
	time_t now = argc > 1 ? (time_t)strtoll(argv[1], NULL, 10) : time(NULL);
	struct tm local;
	char text[64];

	if (!localtime_r(&now, &local) || !strftime(text, sizeof text, "%H %Z", &local)) {
		fputs("tz: no local time\n", stderr);
		return 1;
	}
	puts(text);
	return 0;
}
