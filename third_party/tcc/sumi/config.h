/* TCC's configuration for Sumi (phase 7.8 Task 9), written by hand: TCC's `configure` never
 * runs. xtask compiles `tcc.c` with `-I third_party/tcc/sumi` so that `tcc.h` includes this
 * file. Each line is pinned by xtask's host test `config_h_is_as_pinned`; third_party/tcc/SUMI.md
 * ("Configuration") says why each is there. `{B}` is TCC's own folder (`CONFIG_TCCDIR`, or
 * `-B`), `{R}` is `CONFIG_SYSROOT`: empty for the build that runs on Sumi, the staged root
 * `target/tcc/root` for the Mac's build (xtask passes `-DCONFIG_SYSROOT=...`). */
#define CONFIG_TCC_SUMI 1
#define TCC_VERSION "0.9.28rc"
#define TCC_TARGET_X86_64 1
#define CONFIG_TCC_MUSL 1
#define CONFIG_TCC_PIE 1
#define CONFIG_TCC_BCHECK 0
#define CONFIG_TCC_BACKTRACE 0
#define CONFIG_TCC_SEMLOCK 0
#define CONFIG_TCC_PREDEFS 0
#define CONFIG_TCCDIR "/sys/lib/tcc"
#define CONFIG_TCC_SYSINCLUDEPATHS "{B}/include:{R}/sys/include"
#define CONFIG_TCC_LIBPATHS "{B}:{R}/sys/lib"
#define CONFIG_TCC_CRTPREFIX "{R}/sys/lib"
#define CONFIG_TCC_ELFINTERP "/sys/lib/ld-musl-x86_64.so.1"
