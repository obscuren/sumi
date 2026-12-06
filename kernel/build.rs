fn main() {
    let dir = std::env::var("CARGO_MANIFEST_DIR").unwrap();
    println!("cargo:rustc-link-arg=-T{dir}/linker.ld");
    println!("cargo:rerun-if-changed=linker.ld");
    // The kernel embeds the first userspace program; `cargo xtask` builds it and sets this.
    println!("cargo:rerun-if-env-changed=SUMI_INIT_ELF");
    if std::env::var_os("SUMI_INIT_ELF").is_none() {
        panic!("SUMI_INIT_ELF is not set: build the kernel with `cargo xtask build`");
    }
}
