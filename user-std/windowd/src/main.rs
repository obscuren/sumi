#[cfg(target_os = "sumi")]
mod program;
#[cfg(target_os = "sumi")]
fn main() -> std::process::ExitCode {
    program::main()
}

#[cfg(not(target_os = "sumi"))]
fn main() {
    eprintln!("windowd runs on Sumi");
}
