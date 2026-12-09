//! Link arguments of single test programs: the main-stack sizes two of them ask for in their
//! files (the linker writes `-z stack-size` as the size of the `PT_GNU_STACK` program header,
//! which the kernel reads: invariant M10).

fn main() {
    // 300 MiB: over the most a stack may be (256 MiB), so the program never starts.
    println!("cargo:rustc-link-arg-bin=stack_big=-zstack-size=314572800");
    // 16 KiB: under the least (64 KiB), so it is raised.
    println!("cargo:rustc-link-arg-bin=stack_small=-zstack-size=16384");
    // `exec.ld` links the fixed-address build of `exit_zero` (`cargo xtask` passes it to the
    // linker, which cargo does not track): a change to it relinks.
    println!("cargo:rerun-if-changed=exec.ld");
    println!("cargo:rerun-if-changed=build.rs");
}
