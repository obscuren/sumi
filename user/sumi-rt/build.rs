//! Makes a change to `user.ld` rebuild this crate, and with it relink every program that
//! links it. The script is passed to the linker by `cargo xtask` (`-C link-arg=-T…`), which
//! cargo does not track: without this, a changed script would leave the old programs in
//! `target/user`.

fn main() {
    println!("cargo:rerun-if-changed=user.ld");
    println!("cargo:rerun-if-changed=build.rs");
}
