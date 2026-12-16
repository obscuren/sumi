fn main() -> std::process::ExitCode {
    // A Cargo plugin inherits the caller's Cargo and toolchain. Guest builds
    // must resolve the SDK checkout's rust-toolchain.toml instead. Re-exec
    // before acquiring a build lock and without mutating global environment.
    if std::env::var_os("CARGO").is_some() || std::env::var_os("RUSTUP_TOOLCHAIN").is_some() {
        use std::os::unix::process::CommandExt;
        let err = match std::env::current_exe() {
            Ok(exe) => std::process::Command::new(exe)
                .args(std::env::args_os().skip(1))
                .env_remove("CARGO")
                .env_remove("RUSTUP_TOOLCHAIN")
                .exec(),
            Err(err) => err,
        };
        eprintln!("cargo sumi: {err}");
        return std::process::ExitCode::FAILURE;
    }
    match xtask::sdk::run(std::env::args().skip(1)) {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(message) => {
            eprintln!("cargo sumi: {message}");
            std::process::ExitCode::FAILURE
        }
    }
}
