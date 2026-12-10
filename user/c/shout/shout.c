/* libshout: a library with a greet_name() of its own (phase 7.7 Task 7). Named in
 * LD_PRELOAD it comes before libgreet in musl's search, so a program that calls
 * greet_name() gets this one. */
const char *greet_name(void)
{
	return "preloaded";
}
