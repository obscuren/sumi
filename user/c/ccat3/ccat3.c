/* ccat3: copies its stdin to descriptor 3 (phase 7.6 Task 5b, spec §5.5.4). The fude-jobs
 * boot runs `exec 3>j4.out; echo three | ccat3; exec 3>&-`: Fude hands the shell's fd 3 on as
 * `fd:3`, a stream its pump copies into the file, and sumi-posix's start opens it as
 * descriptor 3. Before 7.6 nothing past 2 was handed on, and the write failed.
 *
 * Exit codes: 0 copied, 1 a read or a write failed (the reason on stderr). */
#include <stdio.h>
#include <unistd.h>

int main(void)
{
	char buf[4096];
	for (;;) {
		ssize_t n = read(0, buf, sizeof buf);
		if (n == 0)
			return 0;
		if (n < 0) {
			perror("ccat3: read");
			return 1;
		}
		for (ssize_t done = 0; done < n;) {
			ssize_t w = write(3, buf + done, (size_t)(n - done));
			if (w < 0) {
				perror("ccat3: write to 3");
				return 1;
			}
			done += w;
		}
	}
}
