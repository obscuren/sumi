#[cfg(not(target_os = "sumi"))]
fn main() {}
#[cfg(target_os = "sumi")]
fn main() -> std::process::ExitCode {
    let Some(h) = sumi_rt::bootstrap().take("bar") else {
        return std::process::ExitCode::FAILURE;
    };
    match sumi_shell::guest::bar(h, |_| Ok(())) {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(_) => std::process::ExitCode::FAILURE,
    }
}
