#![cfg_attr(target_os = "sumi", feature(sumi_ext))]
#[cfg(all(target_os = "sumi", feature = "desktop-tests"))]
mod fixture;
#[cfg(target_os = "sumi")]
mod guest;

#[cfg(all(target_os = "sumi", feature = "desktop-tests"))]
fn main() -> std::process::ExitCode {
    use sumi_rt::{bootstrap, debug_format};
    let mut b = bootstrap();
    let (Some(log), Some(view), Some(parent)) = (b.take("debug_log"), b.take("ns"), b.take("job"))
    else {
        return std::process::ExitCode::FAILURE;
    };
    match fixture::run(log, view, parent) {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(e) => {
            let _ = debug_format(log, format_args!("bundle check failed {e}"));
            std::process::ExitCode::FAILURE
        }
    }
}
#[cfg(not(all(target_os = "sumi", feature = "desktop-tests")))]
fn main() -> std::process::ExitCode {
    std::process::ExitCode::FAILURE
}
