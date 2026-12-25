use super::*;
use consoled::jobs::{Jobs, Out};
use sumi_proto::{screen::mods, window::*};
use sumi_term::{discipline::SessionEvent, modes::Modes};

mod scrolled;
mod selection;
fn key(code: u16, mods: u16) -> LocalInput {
    LocalInput {
        kind: KEY,
        code,
        mods,
        time_ns: 1,
        value: 1,
        position: None,
    }
}
fn edit(index: u8, text: &str) -> Edit {
    Edit {
        index,
        kind: COMMIT_TEXT,
        text: text.into(),
    }
}
fn fixture() -> (Pane, Bounded, Jobs, u32) {
    let (pane, t) = Pane::new(720, 440).unwrap();
    let mut jobs = Jobs::new();
    let j = jobs.open().unwrap();
    jobs.set_front(j).unwrap();
    (pane, t, jobs, j)
}
fn bytes(out: &[Out]) -> Vec<u8> {
    out.iter()
        .flat_map(|o| match o {
            Out::Input { bytes, .. } => bytes.as_slice(),
            _ => &[],
        })
        .copied()
        .collect()
}
/// The next picture, if there is anything new, without its pixels.
pub(crate) fn picture(p: &mut Pane, t: &mut Bounded) {
    if p.needs_frame(t) {
        p.see(t);
        p.committed()
    }
}
#[test]
fn drag_matches_selected_cells_and_previews_without_editing() {
    let (mut pane, mut t, mut jobs, _) = fixture();
    t.feed(b"suminine");
    picture(&mut pane, &mut t);
    pane.start(&mut t, (10, 10));
    pane.extend(&mut t, (35, 10), true);
    picture(&mut pane, &mut t);
    assert!(!pane.in_selection(&t, (-1, 10)));
    assert!(!pane.in_selection(&t, (55, 10)));
    let down = LocalInput {
        kind: BUTTON,
        position: Some((18, 10)),
        ..key(1, 0)
    };
    assert_eq!(
        pane.input(&mut t, &mut jobs, &[down], &[]).1,
        Some(Shortcut::Drag)
    );
    let mut px = vec![0; 720 * 440];
    pane.preview(true);
    pane.paint(&t, &mut px).unwrap();
    assert_eq!(px[0], XRGB.pixel(184, 67, 46));
    assert_eq!(pane.selected(&t).as_deref(), Some("sumi"));
    pane.preview(false);
    pane.paint(&t, &mut px).unwrap();
    assert_ne!(px[0], XRGB.pixel(184, 67, 46));
}
#[test]
fn resize_once_per_grid_and_reject_bad_frames() {
    let (mut p, mut t, _, _) = fixture();
    assert!(p.resize(&mut t, 1, 440).is_err());
    assert!(p.resize(&mut t, MAX_WIDTH + 1, 440).is_err());
    assert!(p.resize(&mut t, 720, 440).unwrap().is_none());
    t.feed(b"line");
    let s = p.resize(&mut t, 900, 520).unwrap().unwrap();
    assert_eq!(s.cols as usize, t.cols());
    assert_eq!(t.cell(0, 0).c, 'l');
    assert!(p.resize(&mut t, 900, 520).unwrap().is_none());
    assert!(p.paint(&t, &mut [0; 2]).is_err());
}
#[test]
fn damage_held_through_failed_lease_and_reconstructed_on_rotation() {
    let (mut p, mut t, _, _) = fixture();
    let mut a = vec![0; 720 * 440];
    let mut b = vec![123; 720 * 440];
    assert!(p.needs_frame(&mut t));
    p.paint(&t, &mut a).unwrap();
    assert!(p.needs_frame(&mut t));
    p.committed();
    assert!(!p.needs_frame(&mut t));
    t.feed(b"Sumi");
    assert!(p.needs_frame(&mut t));
    p.paint(&t, &mut b).unwrap();
    assert_ne!(a, b);
    p.paint(&t, &mut a).unwrap();
    assert_eq!(a, b);
    p.committed();
    p.cursor(false);
    assert!(p.needs_frame(&mut t));
}
#[test]
fn cooked_and_raw_are_ordered_and_composition_never_duplicates() {
    let (mut p, mut t, mut jobs, j) = fixture();
    let keys = [key(0x34, mods::ALT), key(8, 0), key(0x28, 0), key(4, 0)];
    let edits = [
        Edit {
            kind: PREEDIT,
            ..edit(0, "´")
        },
        edit(1, "é"),
        edit(3, "a"),
    ];
    let (out, _) = p.input(&mut t, &mut jobs, &keys, &edits);
    assert_eq!(bytes(&out), "é\n".as_bytes());
    assert_eq!(bytes(&jobs.set_modes(j, 0, Modes::RAW).unwrap()), b"a");
    let (out, _) = p.input(&mut t, &mut jobs, &keys, &edits);
    assert_eq!(bytes(&out), "é\ra".as_bytes());
}
#[test]
fn interrupt_is_an_event_or_a_byte_and_only_the_front_reads() {
    let (mut p, mut t, mut jobs, j) = fixture();
    let ctrl = [key(6, mods::CTRL)];
    let (out, _) = p.input(&mut t, &mut jobs, &ctrl, &[]);
    assert!(out.iter().any(|v| matches!(
        v,
        Out::Event {
            session: 0,
            event: SessionEvent::Interrupt
        }
    )));
    assert!(bytes(&out).is_empty());
    let second = jobs.open().unwrap();
    jobs.set_front(second).unwrap();
    assert!(jobs.set_modes(j, 0, Modes::RAW).is_err());
    jobs.set_modes(second, 0, Modes::RAW).unwrap();
    let (out, _) = p.input(&mut t, &mut jobs, &ctrl, &[]);
    assert!(matches!(out.as_slice(),[Out::Input{job,bytes,..}] if *job==second && bytes==&[3]));
}
#[test]
fn copy_wide_and_combining_characters_without_concealed_bytes() {
    let (mut p, mut t, _, _) = fixture();
    t.feed("a\u{301}界\x1b[8msecret\x1b[0m!".as_bytes());
    let at = |n: i32| (PADDING as i32 + n * p.cell.0 as i32, PADDING as i32);
    let first = at(0);
    let last = at(9);
    let second = at(2);
    picture(&mut p, &mut t);
    p.start(&mut t, last);
    p.extend(&mut t, first, true);
    assert_eq!(p.selected(&t).unwrap(), "a\u{301}界      !");
    p.start(&mut t, second);
    assert_eq!(p.selected(&t).unwrap(), "界");
    p.scroll(&mut t, 3);
    assert_eq!(p.selected(&t).unwrap(), "界");
    p.clear();
    assert_eq!(p.selected(&t), None);
}
#[test]
fn scrollback_is_bounded_and_typing_follows_the_prompt() {
    let (mut p, mut t, mut jobs, _) = fixture();
    for _ in 0..4000 {
        t.feed(b"line\r\n")
    }
    p.scroll(&mut t, i32::MAX);
    assert!(t.display_offset() > 0 && t.display_offset() <= p.rows.history(t.rows(), HISTORY));
    p.input(&mut t, &mut jobs, &[key(4, 0)], &[edit(0, "a")]);
    assert_eq!(t.display_offset(), 0);
}
#[test]
fn primary_needs_a_selection_and_an_unmodified_middle_press() {
    let (mut pane, mut t, mut jobs, _) = fixture();
    picture(&mut pane, &mut t);
    let button = |code, value, x, mods| LocalInput {
        kind: BUTTON,
        code,
        value,
        position: Some((x, 8)),
        mods,
        time_ns: 3,
    };
    for (events, result) in [
        (vec![button(1, 1, 8, 0), button(1, 0, 8, 0)], None),
        (
            vec![button(1, 1, 8, 0), button(1, 0, 72, 0)],
            Some(Shortcut::Select),
        ),
        (vec![button(1, 0, 72, 0)], None),
        (vec![button(3, 1, 8, mods::SHIFT)], None),
        (vec![button(3, 1, 8, 0)], Some(Shortcut::Middle)),
    ] {
        let (output, action) = pane.input(&mut t, &mut jobs, &events, &[]);
        assert!(output.is_empty());
        assert_eq!(action, result);
    }
}
#[test]
fn clipboard_is_deliberate_and_cannot_inject_escape_or_submit() {
    let (mut p, mut t, mut jobs, j) = fixture();
    let (out, action) = p.input(&mut t, &mut jobs, &[key(0x19, mods::SUPER)], &[]);
    assert_eq!(action, Some(Shortcut::Paste));
    assert!(out.is_empty());
    assert!(p.paste(&mut t, &mut jobs, "exit\n").is_none());
    assert!(p.paste(&mut t, &mut jobs, "").is_none());
    assert!(p.paste(&mut t, &mut jobs, &"a".repeat(4097)).is_none());
    assert!(p.paste(&mut t, &mut jobs, &"a".repeat(4096)).is_some());
    jobs.set_modes(j, 0, Modes::RAW).unwrap();
    t.feed(b"\x1b[?2004h");
    assert!(p.paste(&mut t, &mut jobs, "\x1b[201~").is_none());
    assert_eq!(
        bytes(&p.paste(&mut t, &mut jobs, "one\ntwo").unwrap()),
        b"\x1b[200~one\ntwo\x1b[201~"
    );
}

#[test]
fn shell_titles_are_bounded_and_do_not_become_frame_controls() {
    let (_, mut term) = Pane::new(720, 440).unwrap();
    term.feed(b"\x1b]2;~\x07\x1b]2;~/src\x07");
    assert_eq!(caption(&term.take_title().unwrap()), "Suzuri — ~/src");
    assert!(term.take_title().is_none());
    assert_eq!(caption(""), "Suzuri");
    let title = caption(&format!("\u{202e}{}", "茶".repeat(90)));
    assert!(title.len() <= sumi_proto::window::MAX_TITLE_BYTES && title.ends_with('…'));
    assert!(title.chars().all(sumi_proto::window::title_char));
}
