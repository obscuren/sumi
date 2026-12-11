/* t.c: a shared library TCC makes with -shared (phase 7.8). xtask's `tcc::check` runs the
 * library's layout check on it. The const table of a function pointer needs a relocation in
 * read-only data, so the library has a RELRO run to protect. */
int t_value(void)
{
	return 42;
}

int (*const t_table[1])(void) = { t_value };
