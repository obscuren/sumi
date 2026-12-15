#[cfg(not(target_os = "sumi"))]
fn main() {}
#[cfg(target_os = "sumi")]
fn main() -> std::process::ExitCode {
    let mut startup = sumi_rt::bootstrap();
    // A common executable keeps one copy of the fonts in the boot image.
    // The broker starts a separate job and grants only one role per launch.
    let result = if let Some(h) = startup.take("launcher") {
        sumi_shell::guest::launcher(h, |_| Ok(()))
    } else if let Some(h) = startup.take("bar") {
        sumi_shell::guest::bar(h, |_| Ok(()))
    } else if let Some(h) = startup.take("switcher") {
        sumi_shell::guest::switcher(h, |_| Ok(()))
    } else if let Some(h) = startup.take("tray") {
        sumi_shell::guest::tray_host(h, |_| Ok(()))
    } else {
        return std::process::ExitCode::FAILURE;
    };
    match result {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(_) => std::process::ExitCode::FAILURE,
    }
}
