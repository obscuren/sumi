//! The status row (consoles spec §6.2 point 7, desktop spec §7.2; plan 7c Global
//! Constraints): `BAR_HEIGHT_PX` (30) pixels at the bottom of the screen, `face` background,
//! `ink` text in `font_mono` at `FONT_MONO_PX`, the text centred top to bottom:
//!
//! ```text
//! ■ Sumi · sumi     1 [2] 3  4  5 │ 6 — │ 12 log             jeff · Sun 7 Dec 14:03
//! ```
//!
//! The console in front is drawn inverted (`term_fg` on `term_bg`, one cell of it either side:
//! `[2]` above); the seal `■` in `seal`; `12 log` in `ANSI[8]`, or `STATUS_WARN` while the log
//! screen has unseen warnings (spec §7.4), and inverted while it is in front. While the screen
//! in front has a mark (set through the marks connection, or `admin` while `dispd`'s own admin
//! box is shown on it), `■ login` or `■ admin` replaces `■ Sumi · sumi`. The user of the screen in front and the
//! date and time are right-aligned, `TERM_PADDING_PX` from the edge; the left part starts as
//! far from the left edge.

use std::time::Duration;

use sumi_blit::Format;
use sumi_glyphs::{GlyphCache, fill};
use sumi_proto::screen::LOG_SCREEN;
use sumi_style::{
    ANSI, BAR_HEIGHT_PX, FACE, INK, Rgb, SEAL, STATUS_WARN, TERM_BG, TERM_FG, TERM_PADDING_PX,
};

use crate::state::{Mark, State};

/// The font the row is drawn in (`font_mono`), built in.
pub const FONT: &[u8] = include_bytes!("../../../assets/fonts/JetBrainsMono-Regular.ttf");

/// A run of text on the row in one colour pair.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Span {
    pub text: String,
    pub fg: Rgb,
    pub bg: Rgb,
    /// Drawn with one cell of its background either side (the screen in front); shown as
    /// `[text]` by [`Row::left_text`].
    pub boxed: bool,
}

impl Span {
    fn plain(text: impl Into<String>, fg: Rgb) -> Span {
        Span {
            text: text.into(),
            fg,
            bg: FACE,
            boxed: false,
        }
    }

    /// In front: inverted, boxed.
    fn front(text: impl Into<String>) -> Span {
        Span {
            text: text.into(),
            fg: TERM_FG,
            bg: TERM_BG,
            boxed: true,
        }
    }

    /// The cells it takes: one a character, and the two of its box.
    fn cells(&self) -> usize {
        self.text.chars().count() + if self.boxed { 2 } else { 0 }
    }
}

/// The row: spans from the left edge, and spans ending at the right edge.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Row {
    pub left: Vec<Span>,
    pub right: Vec<Span>,
}

fn text(spans: &[Span]) -> String {
    let mut out = String::new();
    for s in spans {
        if s.boxed {
            out.push('[');
            out.push_str(&s.text);
            out.push(']');
        } else {
            out.push_str(&s.text);
        }
    }
    out
}

impl Row {
    /// The left part as text (a boxed span in brackets).
    pub fn left_text(&self) -> String {
        text(&self.left)
    }

    /// The right part as text.
    pub fn right_text(&self) -> String {
        text(&self.right)
    }
}

/// The row for `state`, the host name and the clock text ([`clock`]).
pub fn row(state: &State, hostname: &str, clock: &str) -> Row {
    let front = state.front();
    if front == crate::state::DESKTOP
        && !state.reviewing()
        && state.desktop_state().is_some_and(|s| s.enabled)
    {
        if let Some(w) = state.watch() {
            let operation = if w.operation == sumi_proto::window::watch::CAPTURE {
                "Capture"
            } else {
                "Automation"
            };
            return Row {
                left: vec![
                    Span::front("Ctrl+Alt+Esc to stop"),
                    Span::plain(format!(" {operation}   {} -> {}", w.owner, w.target), SEAL),
                ],
                right: vec![],
            };
        }
        if state.stopping() {
            return Row {
                left: vec![Span::front("Stopping sensitive access")],
                right: vec![],
            };
        }
    }
    let mut left = vec![Span::plain("■", SEAL)];
    left.push(Span::plain(
        match state.mark(front) {
            Mark::None if state.reviewing() => " app permissions".to_string(),
            Mark::None => format!(" Sumi · {hostname}"),
            Mark::Login => " login".to_string(),
            Mark::Admin => " admin".to_string(),
        },
        INK,
    ));
    left.push(Span::plain("    ", INK));
    for n in 1..=5u8 {
        let label = n.to_string();
        left.push(if n == front {
            Span::front(label)
        } else {
            Span::plain(format!(" {label} "), INK)
        });
    }
    left.push(Span::plain("│", INK));
    left.push(if front == crate::state::DESKTOP {
        Span::front("6 desktop")
    } else if state.has_desktop() {
        Span::plain(" 6 desktop ", INK)
    } else {
        Span::plain(" 6 — ", INK)
    });
    left.push(Span::plain("│", INK));
    left.push(if front == LOG_SCREEN {
        Span::front("12 log")
    } else if state.unseen_count() > 0 {
        Span::plain(" 12 log ", STATUS_WARN)
    } else {
        Span::plain(" 12 log ", ANSI[8])
    });
    let user = state.user(front);
    let mut right = Vec::new();
    if !user.is_empty() {
        right.push(Span::plain(format!("{user} · "), INK));
    }
    right.push(Span::plain(clock, INK));
    Row { left, right }
}

/// The pixel of `c` in `format`.
fn pixel(format: Format, c: Rgb) -> u32 {
    format.pixel(c.0, c.1, c.2)
}

/// Draws `row` across the `BAR_HEIGHT_PX` rows of `dst` (rows of `stride` pixels, `width` of
/// them shown) from row `top`: the band in `face`, the text in `cache`'s cells, centred top to
/// bottom, the left part `TERM_PADDING_PX` from the left edge and the right part as far from
/// the right. Nothing outside the band is touched, whatever the sizes.
pub fn draw(
    row: &Row,
    cache: &mut GlyphCache,
    dst: &mut [u32],
    stride: usize,
    width: u32,
    top: u32,
) {
    let format = cache.format();
    let band = BAR_HEIGHT_PX as u32;
    let width = width.min(stride as u32);
    // Only the band's own rows: a smaller `dst` is cut.
    let start = (top as usize).saturating_mul(stride).min(dst.len());
    let end = (top as usize + BAR_HEIGHT_PX)
        .saturating_mul(stride)
        .min(dst.len());
    let dst = &mut dst[start..end];
    fill(dst, stride, 0, 0, width, band, pixel(format, FACE));
    let (cw, ch) = cache.cell_size();
    let y = band.saturating_sub(ch) / 2;
    let pad = TERM_PADDING_PX as u32;
    let mut draw_spans = |spans: &[Span], mut x: u32| {
        for span in spans {
            let (fg, bg) = (pixel(format, span.fg), pixel(format, span.bg));
            let mut cell = |c: char, x: &mut u32| {
                if *x + cw <= width {
                    cache.draw(c, fg, bg, dst, stride, *x, y, 1);
                }
                *x = x.saturating_add(cw);
            };
            if span.boxed {
                cell(' ', &mut x);
            }
            for c in span.text.chars() {
                cell(c, &mut x);
            }
            if span.boxed {
                cell(' ', &mut x);
            }
        }
    };
    draw_spans(&row.left, pad);
    let right_cells: usize = row.right.iter().map(Span::cells).sum();
    let right_w = (right_cells as u32).saturating_mul(cw);
    if let Some(x) = width.checked_sub(pad.saturating_add(right_w)) {
        draw_spans(&row.right, x);
    }
}

/// The date and time of `unix_seconds` in the zone `zone` (a POSIX rule: its offset at that
/// instant, summer time included, phase 7.6 Task 3), as the row shows them: `Sun 7 Dec 14:03`.
pub fn clock(unix_seconds: i64, zone: &sumi_tz::Rule) -> String {
    const DAYS: [&str; 7] = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];
    const MONTHS: [&str; 12] = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];
    let t = zone.calendar(unix_seconds);
    format!(
        "{} {} {} {:02}:{:02}",
        DAYS[usize::from(t.weekday)],
        t.day,
        MONTHS[usize::from(t.month) - 1],
        t.hour,
        t.minute
    )
}

/// The date and time as the desktop bar shows them (`Sat 6 Dec · 14:02`, mockup 03): the
/// login screen's bar (phase 9.11 K1).
pub fn desk_clock(unix_seconds: i64, zone: &sumi_tz::Rule) -> String {
    let row = clock(unix_seconds, zone);
    match row.rsplit_once(' ') {
        Some((date, time)) => format!("{date} · {time}"),
        None => row,
    }
}

/// How long after `wall` (since 1970) the next minute begins: a minute when one begins now.
pub fn to_next_minute(wall: Duration) -> Duration {
    const MINUTE: Duration = Duration::from_secs(60);
    MINUTE - Duration::new(wall.as_secs() % 60, wall.subsec_nanos())
}

#[derive(Clone, Copy)]
pub struct Countdown {
    pub reboot: bool,
    pub deadline: u64,
}
impl Countdown {
    fn remaining(self, now: u64) -> u64 {
        self.deadline.saturating_sub(now).div_ceil(1_000_000_000)
    }
    pub fn add(self, row: &mut Row, now: u64, wall: i64, zone: &sumi_tz::Rule) {
        // Leave consent, credential and automation indicators in control of their space.
        if row.right.is_empty() {
            return;
        }
        let (text, fg) = self.label(now, wall, zone);
        row.right.insert(0, Span::plain(format!("{text}   "), fg));
    }
    /// The countdown's text and colour (`⏻ off 14:05 · 1:00`, the warning colour in the
    /// last minute), on the status row and the login screen's bar.
    pub fn label(self, now: u64, wall: i64, zone: &sumi_tz::Rule) -> (String, Rgb) {
        let left = self.remaining(now);
        let t = zone.calendar(wall.saturating_add(left as i64));
        let when = if left >= 3600 {
            format!("{}:{:02} h", left / 3600, left / 60 % 60)
        } else {
            format!("{}:{:02}", left / 60, left % 60)
        };
        let action = if self.reboot { "↻ reboot" } else { "⏻ off" };
        (
            format!("{action} {:02}:{:02} · {when}", t.hour, t.minute),
            if left <= 60 { STATUS_WARN } else { INK },
        )
    }
}
pub struct Announcement {
    pub countdown: Option<Countdown>,
    pub going_down: bool,
    pub text: String,
    pub summary: String,
}
pub fn announce(
    n: sumi_proto::screen::Notice<'_>,
    now: u64,
    wall: i64,
    zone: &sumi_tz::Rule,
) -> Announcement {
    use sumi_proto::screen::*;
    let reboot = n.action == sumi_proto::power::ACTION_REBOOT;
    let c = Countdown {
        reboot,
        deadline: n.deadline_ns,
    };
    let left = c.remaining(now);
    let end = wall.saturating_add(left as i64);
    let t = zone.calendar(end);
    let at = format!("{:02}:{:02}", t.hour, t.minute);
    let action = if reboot { "reboot" } else { "power off" };
    let (kind, body) = match n.kind {
        NOTICE_CANCELLED => (
            "cancelled",
            format!(
                "The system {} has been cancelled.",
                if reboot { "reboot" } else { "power-off" }
            ),
        ),
        NOTICE_GOING_DOWN => (
            "going down",
            format!(
                "The system is {} now.",
                if reboot { "rebooting" } else { "powering off" }
            ),
        ),
        _ => {
            let (count, unit) = if left < 60 {
                (left, "second")
            } else {
                (left.div_ceil(60), "minute")
            };
            (
                if n.kind == NOTICE_REMINDER {
                    "reminder"
                } else {
                    "scheduled"
                },
                format!(
                    "The system will {action} at {at} {} (in {count} {unit}{}).",
                    zone.local(end).abbreviation,
                    if count == 1 { "" } else { "s" }
                ),
            )
        }
    };
    let mut text = format!(
        "Broadcast message ({} {}): {body}",
        clock(wall, zone),
        zone.local(wall).abbreviation
    );
    // Never feed terminal controls from an administrator's supplied message.
    let message: String = n.message.chars().filter(|ch| !ch.is_control()).collect();
    if !message.is_empty() {
        text.push(' ');
        text.push_str(&message)
    }
    Announcement {
        countdown: matches!(n.kind, NOTICE_SCHEDULED | NOTICE_REMINDER).then_some(c),
        going_down: n.kind == NOTICE_GOING_DOWN,
        text,
        summary: format!("{kind} {action} at {at}"),
    }
}
#[test]
fn shutdown_messages_and_countdown() {
    use sumi_proto::{power::*, screen::*};
    let zone = sumi_tz::Rule::parse("CET-1").unwrap();
    let mut n = Notice {
        kind: NOTICE_SCHEDULED,
        action: ACTION_POWER_OFF,
        deadline_ns: 300_000_000_000,
        message: "Save\x1b now",
    };
    let a = announce(n, 0, 46800, &zone);
    assert_eq!(
        a.text,
        "Broadcast message (Thu 1 Jan 14:00 CET): The system will power off at 14:05 CET (in 5 minutes). Save now"
    );
    let mut row = Row {
        right: vec![Span::plain("clock", INK)],
        ..Default::default()
    };
    a.countdown
        .unwrap()
        .add(&mut row, 240_000_000_000, 47040, &zone);
    assert_eq!(row.right_text(), "⏻ off 14:05 · 1:00   clock");
    assert_eq!(row.right[0].fg, STATUS_WARN);
    n.kind = NOTICE_CANCELLED;
    assert!(announce(n, 0, 0, &zone).countdown.is_none());
    n.action = ACTION_REBOOT;
    n.kind = NOTICE_GOING_DOWN;
    assert!(announce(n, 0, 0, &zone).text.contains("rebooting now."));
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::{Config, State};
    use sumi_proto::OK;
    use sumi_proto::input::{InputEvent, KEY};
    use sumi_proto::screen::{LOG_SCREEN, MARK_LOGIN};
    use sumi_style::{ANSI, FACE, INK, SEAL, STATUS_WARN, TERM_BG, TERM_FG};

    /// Console 2 in front (Super+F2) with the user `jeff`; every screen attached.
    fn state() -> State {
        let mut s = State::new(Config {
            width: 1920,
            height: 1170,
            full_height: 1200,
            log_frames: false,
            crash_key: false,
        });
        for n in [1u8, 2, 3, 4, 5, LOG_SCREEN] {
            assert_eq!(s.attach(u64::from(n), n, [n; 16]), OK);
        }
        for (code, value) in [(0xE3, 1), (0x3B, 1), (0x3B, 0), (0xE3, 0)] {
            s.input(&InputEvent {
                time_ns: 0,
                kind: KEY,
                code,
                value,
            });
        }
        assert_eq!(s.set_user(&[2; 16], "jeff"), OK);
        s.take();
        assert_eq!(s.front(), 2);
        s
    }

    fn span<'a>(row: &'a Row, text: &str) -> &'a Span {
        row.left
            .iter()
            .chain(&row.right)
            .find(|s| s.text.contains(text))
            .unwrap_or_else(|| panic!("no span {text:?} in {row:?}"))
    }

    /// The spec's line, from a state: console 2 in front, `jeff` on 2, no unseen warnings;
    /// with 3 unseen, `12 log` in the warning colour; with the login mark on 2, `■ login` on
    /// the left.
    #[test]
    fn desktop_label_follows_registration_and_focus() {
        let mut s = state();
        s.register_desktop().unwrap();
        assert!(!span(&row(&s, "sumi", ""), "6 desktop").boxed);
        for code in [0xe3, 0x3f] {
            s.input(&InputEvent {
                time_ns: 1,
                kind: KEY,
                code,
                value: 1,
            });
        }
        assert!(span(&row(&s, "sumi", ""), "6 desktop").boxed);
        s.retire_desktop();
        assert!(row(&s, "sumi", "").left_text().contains("6 —"));
    }
    #[test]
    fn status_row_text() {
        let mut s = state();
        let clock = "Sun 7 Dec 14:03";
        let r = row(&s, "sumi", clock);
        assert_eq!(
            r.left_text(),
            "■ Sumi · sumi     1 [2] 3  4  5 │ 6 — │ 12 log "
        );
        assert_eq!(r.right_text(), "jeff · Sun 7 Dec 14:03");
        assert_eq!(
            format!("{}            {}", r.left_text(), r.right_text()),
            "■ Sumi · sumi     1 [2] 3  4  5 │ 6 — │ 12 log             jeff · Sun 7 Dec 14:03"
        );
        assert_eq!(span(&r, "■").fg, SEAL);
        let two = r.left.iter().find(|s| s.boxed).unwrap();
        assert_eq!((two.text.as_str(), two.fg, two.bg), ("2", TERM_FG, TERM_BG));
        assert_eq!(span(&r, "Sumi").fg, INK);
        // The decided look: ink text, but for the front box, the seal and `12 log`.
        assert_eq!(span(&r, "│").fg, INK);
        assert_eq!(span(&r, "6 —").fg, INK);
        assert!(
            r.left
                .iter()
                .chain(&r.right)
                .filter(|s| !s.boxed)
                .all(|s| s.bg == FACE)
        );
        assert_eq!(span(&r, "12 log").fg, ANSI[8]);
        s.unseen(u64::from(LOG_SCREEN), 3);
        let r = row(&s, "sumi", clock);
        assert_eq!(span(&r, "12 log").fg, STATUS_WARN);
        assert_eq!(s.set_mark(&[2; 16], MARK_LOGIN), OK);
        let r = row(&s, "sumi", clock);
        assert_eq!(r.left_text(), "■ login     1 [2] 3  4  5 │ 6 — │ 12 log ");
        assert_eq!(span(&r, "■").fg, SEAL);
        // The mark is the screen in front's: console 3 has none.
        let mut three = state();
        assert_eq!(three.set_mark(&[3; 16], MARK_LOGIN), OK);
        assert!(
            row(&three, "sumi", clock)
                .left_text()
                .starts_with("■ Sumi · sumi")
        );
        // No user: the time alone; another host name. Nothing attached: the log screen in
        // front (R97).
        let fresh = State::new(Config {
            width: 1920,
            height: 1170,
            full_height: 1200,
            log_frames: false,
            crash_key: false,
        });
        let r = row(&fresh, "nostromo", clock);
        assert_eq!(
            r.left_text(),
            "■ Sumi · nostromo     1  2  3  4  5 │ 6 — │[12 log]"
        );
        assert_eq!(r.right_text(), clock);
        let _ = &mut three;
    }

    /// The log screen in front: `12 log` boxed, no console boxed.
    #[test]
    fn status_row_with_the_log_in_front() {
        let mut s = state();
        for (code, value) in [(0xE3, 1), (0x45, 1), (0x45, 0), (0xE3, 0)] {
            s.input(&InputEvent {
                time_ns: 0,
                kind: KEY,
                code,
                value,
            });
        }
        s.take();
        let r = row(&s, "sumi", "x");
        assert_eq!(
            r.left_text(),
            "■ Sumi · sumi     1  2  3  4  5 │ 6 — │[12 log]"
        );
        assert_eq!(r.right_text(), "x", "the log screen has no user");
    }

    /// The row fills its band in `face`, boxes the screen in front, and leaves everything
    /// outside the band alone, even in a buffer too narrow or too short for it.
    #[test]
    fn row_draws_inside_its_band() {
        let format = Format {
            red_shift: 16,
            green_shift: 8,
            blue_shift: 0,
        };
        let mut cache = GlyphCache::new(FONT, sumi_style::FONT_MONO_PX, format);
        let (w, h) = (1000usize, 50usize);
        let mut buf = vec![7u32; w * h];
        let r = row(&state(), "sumi", "Mon 7 Dec 14:03");
        draw(&r, &mut cache, &mut buf, w, w as u32, 10);
        let face = pixel(format, FACE);
        let band = 10..10 + BAR_HEIGHT_PX;
        for (i, &p) in buf.iter().enumerate() {
            if !band.contains(&(i / w)) {
                assert_eq!(p, 7, "pixel {i} outside the band");
            }
        }
        assert_eq!((buf[10 * w], buf[10 * w + w - 1]), (face, face));
        assert!(buf.contains(&pixel(format, TERM_BG)), "the box of 2");
        assert!(buf.contains(&pixel(format, SEAL)), "the seal");
        // Too small: no panic.
        let mut small = vec![0u32; 30 * 5];
        draw(&r, &mut cache, &mut small, 30, 30, 2);
        draw(&r, &mut cache, &mut small, 30, 9999, 9999);
        draw(&r, &mut cache, &mut [], 0, 100, 0);
    }

    #[test]
    fn clock_text() {
        let utc = sumi_tz::Rule::UTC;
        let zone = |rule: &str| sumi_tz::Rule::parse(rule).unwrap();
        // 2026-12-07 14:03:00 UTC, a Monday; 2026-12-08 is a Tuesday.
        assert_eq!(clock(1_796_652_180, &utc), "Mon 7 Dec 14:03");
        assert_eq!(clock(1_796_652_180 + 59, &utc), "Mon 7 Dec 14:03");
        assert_eq!(clock(1_796_738_580, &utc), "Tue 8 Dec 14:03");
        // An offset that crosses midnight: 23:30 UTC on 7 Dec at +05:30 is 05:00 on 8 Dec.
        assert_eq!(
            clock(1_796_686_200, &zone("<+0530>-5:30")),
            "Tue 8 Dec 05:00"
        );
        assert_eq!(clock(1_796_686_200, &zone("<-12>12")), "Mon 7 Dec 11:30");
        assert_eq!(clock(0, &utc), "Thu 1 Jan 00:00");
        assert_eq!(clock(-1, &utc), "Wed 31 Dec 23:59");
        // 29 February 2028.
        assert_eq!(clock(1_835_395_200, &utc), "Tue 29 Feb 00:00");
        // The login screen's bar puts a dot between the date and the time (V03-1).
        assert_eq!(desk_clock(1_796_652_180, &utc), "Mon 7 Dec · 14:03");
        assert_eq!(desk_clock(0, &utc), "Thu 1 Jan · 00:00");
        // Anything at all: no panic.
        for t in [i64::MIN, i64::MAX, i64::MIN + 1] {
            let _ = clock(t, &zone("<+14>-14"));
            let _ = clock(t, &zone("<-12>12"));
            let _ = clock(t, &zone("CET-1CEST,M3.5.0,M10.5.0/3"));
        }
    }

    /// The row's minute timer fires as the minute begins, never before it, whatever part of a
    /// second the clock is at.
    #[test]
    fn the_minute_timer_ends_with_the_minute() {
        let minute = 1_796_652_180;
        for (wall, want) in [
            (Duration::new(minute, 0), Duration::from_secs(60)),
            (
                Duration::new(minute, 900_000_000),
                Duration::from_millis(59_100),
            ),
            (
                Duration::new(minute + 59, 999_999_999),
                Duration::from_nanos(1),
            ),
            // No date: the time since boot.
            (Duration::from_secs(5), Duration::from_secs(55)),
            (Duration::ZERO, Duration::from_secs(60)),
        ] {
            assert_eq!(to_next_minute(wall), want, "{wall:?}");
        }
        assert!(to_next_minute(Duration::MAX) <= Duration::from_secs(60));
    }

    /// Phase 7.6 Task 3: the row follows the rule, summer time included.
    #[test]
    fn clock_follows_summer_time() {
        let cet = sumi_tz::Rule::parse("CET-1CEST,M3.5.0,M10.5.0/3").unwrap();
        // 2026-12-07 14:03 UTC is 15:03 in winter; 2026-07-07 14:03 UTC is 16:03 in summer.
        assert_eq!(clock(1_796_652_180, &cet), "Mon 7 Dec 15:03");
        assert_eq!(clock(1_783_432_980, &cet), "Tue 7 Jul 16:03");
        // The same wall time one hour apart across the change on 2026-03-29 (01:00 UTC).
        assert_eq!(clock(1_774_745_999 - 59, &cet), "Sun 29 Mar 01:59");
        assert_eq!(clock(1_774_746_000, &cet), "Sun 29 Mar 03:00");
    }
}
