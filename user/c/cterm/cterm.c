/* cterm <case>: a C program sees the terminal (phase 7.5b Task 6; spec §5.1, invariant P7),
 * through musl over `sumi-posix`. It prints one line on stdout (the fude-term boot sends it to
 * a `.out` file in `/tmp`, so stdout is no terminal there):
 *
 * - `isatty`: `isatty <0|1><0|1><0|1>`, `isatty()` of fd 0, 1 and 2.
 * - `termios`: on fd 0, turns `ECHO` off and sets `IXOFF` (a bit the console has no mode for:
 *   kept and reported back), reads both back, then puts the settings back and reads `ECHO` on
 *   again: `termios ok`, or `termios bad: <what>`.
 * - `winsize`: `winsize <cols>x<rows>`, `TIOCGWINSZ` on fd 0.
 * - `interrupt`: takes `sumi_interrupt_fd()` (Ctrl+C reaches the program, not a kill), says
 *   `waiting`, then reads one byte from it: `interrupted` once Ctrl+C is pressed.
 *
 * Exit codes: 0 answered, 1 a call failed (the reason on stderr), 2 bad arguments. */
#include <errno.h>
#include <stdio.h>
#include <string.h>
#include <sys/ioctl.h>
#include <termios.h>
#include <unistd.h>

#include <sumi/interrupt.h>

static int fail(const char *what)
{
	fprintf(stderr, "cterm: %s: %s\n", what, strerror(errno));
	return 1;
}

static int case_isatty(void)
{
	printf("isatty %d%d%d\n", isatty(0), isatty(1), isatty(2));
	return 0;
}

static int case_termios(void)
{
	struct termios found, t, back;
	if (tcgetattr(0, &found) != 0)
		return fail("tcgetattr");
	if (!(found.c_lflag & ECHO)) {
		printf("termios bad: echo off at start\n");
		return 0;
	}
	t = found;
	t.c_lflag &= ~(tcflag_t)ECHO;
	t.c_iflag |= IXOFF;
	if (tcsetattr(0, TCSANOW, &t) != 0)
		return fail("tcsetattr");
	if (tcgetattr(0, &back) != 0)
		return fail("tcgetattr");
	const char *bad = NULL;
	if (back.c_lflag & ECHO)
		bad = "echo still on";
	else if (!(back.c_iflag & IXOFF))
		bad = "IXOFF not kept";
	if (tcsetattr(0, TCSANOW, &found) != 0)
		return fail("tcsetattr back");
	if (tcgetattr(0, &back) != 0)
		return fail("tcgetattr");
	if (!bad && !(back.c_lflag & ECHO))
		bad = "echo not back on";
	if (bad)
		printf("termios bad: %s\n", bad);
	else
		printf("termios ok\n");
	return 0;
}

static int case_winsize(void)
{
	struct winsize w;
	if (ioctl(0, TIOCGWINSZ, &w) != 0)
		return fail("TIOCGWINSZ");
	printf("winsize %ux%u\n", (unsigned)w.ws_col, (unsigned)w.ws_row);
	return 0;
}

static int case_interrupt(void)
{
	int fd = sumi_interrupt_fd();
	if (fd < 0)
		return fail("sumi_interrupt_fd");
	printf("waiting\n");
	fflush(stdout);
	char c;
	ssize_t n = read(fd, &c, 1);
	if (n < 0)
		return fail("read");
	if (n == 0) {
		printf("no interrupt: the starter is gone\n");
		return 0;
	}
	printf(c == 0x03 ? "interrupted\n" : "interrupt byte %d\n", c);
	return 0;
}

int main(int argc, char **argv)
{
	const char *c = argc == 2 ? argv[1] : "";
	if (strcmp(c, "isatty") == 0)
		return case_isatty();
	if (strcmp(c, "termios") == 0)
		return case_termios();
	if (strcmp(c, "winsize") == 0)
		return case_winsize();
	if (strcmp(c, "interrupt") == 0)
		return case_interrupt();
	fprintf(stderr, "usage: cterm isatty|termios|winsize|interrupt\n");
	return 2;
}
