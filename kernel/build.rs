//! Links the kernel with `linker.ld`, and passes on the paths of the user programs a ktest
//! kernel embeds (set by `cargo xtask`).

fn main() {
    println!("cargo:rustc-check-cfg=cfg(arm_boot_check)");
    let arch = std::env::var("CARGO_CFG_TARGET_ARCH").unwrap();
    println!("cargo:rustc-env=SUMI_KERNEL_ARCH={arch}");
    if arch == "aarch64" && std::env::var_os("CARGO_FEATURE_ARM_BOOT_CHECK").is_some() {
        println!("cargo:rustc-cfg=arm_boot_check");
    }
    let dir = std::env::var("CARGO_MANIFEST_DIR").unwrap();
    println!("cargo:rustc-link-arg=-T{dir}/linker.ld");
    println!("cargo:rerun-if-changed=linker.ld");
    // A ktest kernel embeds userspace programs (test fixtures); `cargo xtask` builds them and
    // passes their paths in these variables. A normal kernel embeds none: it starts init from
    // the ramdisk.
    let mut embedded = vec![];
    if std::env::var_os("CARGO_FEATURE_KTEST").is_some() {
        embedded.extend([
            "SUMI_CORES_ELF",
            "SUMI_TEST_FAULT_NULL_ELF",
            "SUMI_TEST_BAD_PTR_ELF",
            "SUMI_TEST_HANDLE_RULES_ELF",
            "SUMI_TEST_EXIT_ZERO_ELF",
        ]);
    }
    for var in embedded {
        println!("cargo:rerun-if-env-changed={var}");
        if std::env::var_os(var).is_none() {
            panic!("{var} is not set: build the kernel with `cargo xtask build`");
        }
    }
}
