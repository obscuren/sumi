/* cfake: a program that is not the one its name says (phase 7.6 Task 1; spec §5.1, the
 * `sudo` view). The fude-libs boot copies it to /tmp/p/id: in a view whose /bin is that folder
 * (`stacktest sudo-view-id`), or with /tmp/p first in PATH (`PATH=/tmp/p:/bin sudo fude -c id`),
 * a root program that started "id" through the asker's view or search path would run this
 * file and print `fake: id`. With the fix, `privd` gives the root program the system's view
 * and PATH=/bin, and the image's `id` answers `uid=0(root) ...` instead.
 *
 * It prints `fake: <argv[0]>` and returns 0. */
#include <stdio.h>

int main(int argc, char **argv)
{
	printf("fake: %s\n", argc > 0 ? argv[0] : "");
	return 0;
}
