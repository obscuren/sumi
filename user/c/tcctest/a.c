/* a.c: one member of the archive `libab.a` (phase 7.8 Task 11). xtask's `tcc::check` and the
 * fude-tcc-static boot compile it with `tcc -c`, archive it with `b.c`'s object (`tcc -ar`),
 * and link `ab.c` static against the archive. */
int a_value(void)
{
	return 1;
}
