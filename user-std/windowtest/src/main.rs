#![cfg_attr(target_os = "sumi", feature(sumi_ext))]
#[cfg(target_os = "sumi")]
mod controller;
#[cfg(target_os = "sumi")]
fn main() -> std::process::ExitCode {
    controller::main()
}
#[cfg(not(target_os = "sumi"))]
fn main() {}
