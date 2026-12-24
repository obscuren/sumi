#![cfg_attr(target_os = "sumi", feature(sumi_ext))]
#[cfg(target_os = "sumi")]
mod consent;
#[cfg(target_os = "sumi")]
mod driver;
#[cfg(target_os = "sumi")]
mod files;
#[cfg(all(target_os = "sumi", feature = "desktop-tests"))]
mod fixture;
#[cfg(target_os = "sumi")]
mod guest;

#[cfg(target_os = "sumi")]
fn main() -> std::process::ExitCode {
    use sumi_rt::{bootstrap, debug_format};
    let mut b = bootstrap();
    let (Some(view), Some(parent)) = (b.take("ns"), b.take("job")) else {
        return std::process::ExitCode::FAILURE;
    };
    let log = b.take("debug_log");
    if let Some(log) = log {
        guest::log_to(log);
    }
    if let Some(login) = b.take("desktop-login") {
        let Some(control) = b.take("session-control").map(guest::own) else {
            return std::process::ExitCode::FAILURE;
        };
        return match driver::desktop::serve(login, view, parent, control) {
            Ok(()) => std::process::ExitCode::SUCCESS,
            Err(_) => std::process::ExitCode::FAILURE,
        };
    }
    let result = match (b.take("issuer"), b.take("applications")) {
        (Some(issuer), Some(root)) => driver::serve_session(
            issuer,
            root,
            view,
            parent,
            b.take("session-control").map(guest::own),
        )
        .map_err(|e| format!("session ended {e:?}")),
        #[cfg(feature = "desktop-tests")]
        (None, None) if std::env::args().nth(1).as_deref() == Some("sdk") => match log {
            Some(log) => driver::sdk::serve(log, view, parent),
            None => Err("missing log".into()),
        },
        #[cfg(feature = "desktop-tests")]
        (None, None) if std::env::args().nth(1).as_deref() == Some("terminal") => match log {
            Some(log) => fixture::terminal::run(log, view, parent),
            None => Err("missing log".into()),
        },
        #[cfg(feature = "desktop-tests")]
        (None, None) => match (log, b.take("outgoing")) {
            (Some(log), Some(o)) => fixture::run(log, view, parent, o),
            _ => Err("missing test endpoint".into()),
        },
        _ => Err("missing session authority".into()),
    };
    match result {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(e) => {
            if let Some(log) = log {
                let _ = debug_format(log, format_args!("bundle check failed {e}"));
            }
            std::process::ExitCode::FAILURE
        }
    }
}
#[cfg(not(target_os = "sumi"))]
fn main() {}
