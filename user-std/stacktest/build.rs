//! `bigstack` asks in its file for a 300 MiB main stack (the linker writes `-z stack-size` as
//! the size of the `PT_GNU_STACK` program header, which the kernel and `std`'s `Command` read:
//! invariant M10), over the most a stack may be (256 MiB), so it never starts.

fn main() {
    println!("cargo:rustc-link-arg-bin=bigstack=-zstack-size=314572800");
    println!("cargo:rerun-if-changed=build.rs");
}
