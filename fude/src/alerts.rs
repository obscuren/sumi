//! Storage alerts and owner notices at the prompt (6I-11c). On Sumi,
//! before each prompt, one `NOWAIT` wait on the shell's own /home
//! connection (`sumi_rt::kura::Follow`) says what is new; the alerts are
//! printed, and the owner's outstanding notices are fetched through
//! `NOTICE`, printed and acknowledged. The first prompt always fetches
//! notices (the login delivery) and, when the pool is not Healthy, says
//! its state once (the login catch-up). Nothing older is replayed.
//!
//! The lines are made here, on every platform, so they are host-tested.
use sumi_proto::kura::{
    Notice,
    alert::follow::{Event, state_text},
    notice::escape_hidden,
};

/// The line for one event, if it has one. `Notices` has none: the
/// notices themselves are printed ([`notice_line`]).
pub fn event_line(e: &Event) -> Option<String> {
    let text = match e {
        Event::Alert(a) => a.text()?,
        Event::State(s) => state_text(*s)?,
        Event::Lost => "Earlier storage alerts were missed",
        Event::Notices | Event::Restarted | Event::Timeout => return None,
    };
    Some(format!("Kura: {text}"))
}

/// The line for an owner notice: its one-line text and, when that does
/// not already say it, its detail (a file notice's full path). Control
/// and format characters (bidi overrides and the like) print as `\u{…}`
/// escapes, as the service sends them; a kind newer than this build
/// (above `LAST_REASON`) prints a generic text, so it is still
/// acknowledged.
pub fn notice_line(n: &Notice) -> Option<String> {
    let text = escape_hidden(&n.text()?);
    let detail = escape_hidden(n.detail.trim());
    let detail = detail.as_str();
    Some(if detail.is_empty() || detail == text {
        format!("Kura #{}: {text}", n.id)
    } else {
        format!("Kura #{}: {text} ({detail})", n.id)
    })
}

#[cfg(target_os = "sumi")]
mod guest {
    use super::{event_line, notice_line};
    use std::io::Write;
    use std::sync::{Mutex, PoisonError};
    use sumi_proto::kura::alert::follow::{Event, refused};
    use sumi_rt::{deadline_after, handle_close, ns};

    const WAIT_NS: u64 = 250_000_000;
    /// The most notices one prompt prints.
    const NOTICES: usize = 16;

    struct Console {
        follow: Option<sumi_rt::kura::Follow>,
        first: bool,
        /// The service has no `ALERT` for this shell: stop asking.
        refused: bool,
    }

    static CONSOLE: Mutex<Console> = Mutex::new(Console {
        follow: None,
        first: true,
        refused: false,
    });

    /// What is new, printed before the prompt.
    pub fn at_prompt() {
        let mut c = CONSOLE.lock().unwrap_or_else(PoisonError::into_inner);
        let mut lines = Vec::new();
        let mut fetch = std::mem::take(&mut c.first);
        if !c.refused {
            if c.follow.is_none() {
                c.follow = ns::root().map(sumi_rt::kura::follow);
            }
            if let Some(f) = c.follow.as_mut() {
                match f.poll_nowait(deadline_after(WAIT_NS)) {
                    Ok(events) => {
                        fetch |= events.contains(&Event::Notices);
                        lines.extend(events.iter().filter_map(event_line));
                    }
                    Err(s) if refused(s) => c.refused = true,
                    Err(_) => {}
                }
            }
        }
        drop(c);
        let mut out = std::io::stderr().lock();
        for line in lines {
            if writeln!(out, "{line}").is_err() {
                return;
            }
        }
        if fetch && let Some(view) = ns::root() {
            for _ in 0..NOTICES {
                let until = deadline_after(2 * WAIT_NS);
                let Ok(Some(n)) = sumi_rt::kura::notice(view, 0, until) else {
                    break;
                };
                let Some(line) = notice_line(&n) else { break };
                if writeln!(out, "{line}").is_err()
                    || out.flush().is_err()
                    || sumi_rt::kura::notice(view, n.id, until).is_err()
                {
                    break;
                }
            }
            let _ = handle_close(view);
        }
        let _ = out.flush();
    }
}
#[cfg(target_os = "sumi")]
pub use guest::at_prompt;

#[cfg(test)]
mod tests;
