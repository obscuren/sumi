use super::*;
use crate::keys::usage;
use crate::paint::*;
use crate::state::Config;
use sumi_proto::OK;
use sumi_proto::input::{self, InputEvent};
use sumi_proto::screen::LOG_SCREEN;
use sumi_proto::screen::login::{CAP, Kind, Message};

const XRGB: Format = Format {
    red_shift: 16,
    green_shift: 8,
    blue_shift: 0,
};
const BGRX: Format = Format {
    red_shift: 0,
    green_shift: 8,
    blue_shift: 16,
};
const W: u32 = 1280;
const H: u32 = 800;

fn form<'a>(phase: Phase, name: &'a str, locked: bool) -> Form<'a> {
    Form {
        layout: "us",
        name,
        phase,
        dots: 8,
        password: true,
        locked,
        trial_boot: false,
        pointer: None,
        held: false,
        shutdown_focus: false,
        power: None,
    }
}

fn screen(f: &Form<'_>, format: Format) -> Vec<u32> {
    let mut fb = vec![0; (W * H) as usize];
    let mut text = Text::default();
    assert!(draw(
        f, "sumi", &mut text, format, &mut fb, W as usize, W, H
    ));
    fb
}

fn at(fb: &[u32], x: u32, y: u32) -> u32 {
    fb[(y * W + x) as usize]
}

fn px(c: Rgb) -> u32 {
    XRGB.pixel(c.0, c.1, c.2)
}

/// The notice fits between the seal and the login box, even on the
/// smallest supported desktop. It must leave the fields and buttons in
/// exactly the same place and never appear over a locked user's name.
#[test]
fn the_trial_notice_fits_above_the_login_box() {
    for s in TRIAL_LINES {
        assert!(fits(s), "{s}");
    }
    assert!(TRIAL_LINES[1].contains("old default"));
    assert!(TRIAL_LINES[2].contains("kura system keep"));
    let mut f = form(Phase::Entry, "", false);
    let ordinary = screen(&f, XRGB);
    f.trial_boot = true;
    let trial = screen(&f, XRGB);
    let y = (H / 2) as usize;
    let width = W as usize;
    assert_eq!(trial[..(y - 60) * width], ordinary[..(y - 60) * width]);
    assert_eq!(trial[y * width..], ordinary[y * width..]);
    for i in 0..3 {
        let row = (y - 57 + 18 * i) * width;
        let area = row..row + 18 * width;
        assert_ne!(trial[area.clone()], ordinary[area]);
    }
    f.locked = true;
    let locked = screen(&f, XRGB);
    f.trial_boot = false;
    assert_eq!(locked, screen(&f, XRGB));
}

/// KuraFS 6M-3b-2 and phase 9.11 K1: the setup lines, and every other phase's lines and
/// status, fit the form's text column in Plex Sans 13 as `draw` lays them out, uncut and
/// with no missing glyph.
#[test]
fn the_setup_lines_fit_the_form() {
    for line in SETUP_LINES {
        assert!(fits(line), "{line}");
    }
    assert!(SETUP_LINES[2].contains("console 1"));
    for phase in [
        Phase::Offline,
        Phase::Entry,
        Phase::Checking,
        Phase::Refused,
        Phase::Locking,
        Phase::Confirm,
        Phase::Link,
        Phase::Linking,
        Phase::LinkFailed,
        Phase::Ending,
        Phase::Waiting,
        Phase::ForceConfirm,
        Phase::Setup,
    ] {
        for line in lines(phase).iter().chain([&status(phase)]) {
            assert!(fits(line), "{phase:?}: {line}");
        }
        // Three lines of 24 px from the top of the text area stay inside the box.
        assert!(44 + 24 * lines(phase).len() as u32 <= BOX_H - 8);
    }
    // Phase 9.11 K1c: the Shut down… box's status lines fit its column.
    for phase in [
        Phase::Power,
        Phase::PowerChecking,
        Phase::PowerRefused,
        Phase::PowerUnavailable,
        Phase::PowerGoing,
        Phase::PowerWaiting,
        Phase::PowerForce,
        Phase::PowerCancelling,
    ] {
        for restart in [false, true] {
            let line = power_status(phase, restart);
            assert!(
                crate::paint::measure(line, UI) <= crate::adminbox::MIN_W - 40,
                "{line}"
            );
        }
    }
}

// V03-6: the status line is padded inside the box, under the button row.
const _: () = assert!(STATUS_Y >= DEFAULT_BUTTON.1 + DEFAULT_BUTTON.3 + 2);
const _: () = assert!(STATUS_Y + 20 <= BOX_H - 4);

/// V03-4: the pointer is the desktop's arrow in ink and paper, with nothing of the old
/// hollow wedge around it; a held button swaps the colours as on the desktop.
#[test]
fn the_greeter_draws_the_desktop_arrow_and_no_wedge() {
    for held in [false, true] {
        let mut f = form(Phase::Entry, "jeff", false);
        f.pointer = Some((60, 60));
        f.held = held;
        let fb = screen(&f, XRGB);
        let (ink, paper) = if held { (PAPER, INK) } else { (INK, PAPER) };
        for dy in 0..pointer::HEIGHT + 4 {
            for dx in 0..pointer::WIDTH + 4 {
                let want = match pointer::sample(false, dx as u8, dy as u8) {
                    Some(true) => ink,
                    Some(false) => paper,
                    None => DESK,
                };
                assert_eq!(at(&fb, 60 + dx, 60 + dy), px(want), "({dx}, {dy})");
            }
        }
    }
    // No pointer before the mouse moves.
    let fb = screen(&form(Phase::Entry, "", false), XRGB);
    assert_eq!(at(&fb, 61, 62), px(DESK));
}

/// V03-5, V03-7, V03-3: the layout button is gone from the box; its slot left of the
/// default button holds Shut down… (decision 1, mockup 03), plain raised and unringed, with
/// plain face left of it; the default button is ringed by a 1 px outline, not a 2 px ink
/// border. Tab's focus on Shut down… moves the ring to it.
#[test]
fn the_box_has_shut_down_left_of_a_ringed_default_button() {
    let fb = screen(&form(Phase::Entry, "jeff", false), XRGB);
    let (x, y) = origin(W, H);
    let (bx, by, bw, bh) = DEFAULT_BUTTON;
    let (sx, sy, sw, sh) = SHUTDOWN_BUTTON;
    assert_eq!((sy, sh), (by, bh), "one row");
    assert!(
        sx + sw + 4 <= bx,
        "left of the default button, apart from its ring"
    );
    for yy in y + by - 2..y + by + bh + 2 {
        for xx in x + 8..x + sx - 2 {
            assert_eq!(at(&fb, xx, yy), px(FACE), "({}, {})", xx - x, yy - y);
        }
    }
    let mid = y + by + bh / 2;
    assert_eq!(at(&fb, x + bx - 2, mid), px(FACE));
    assert_eq!(at(&fb, x + bx - 1, mid), px(OUTLINE));
    assert_eq!(at(&fb, x + bx, mid), px(BEVEL_LIGHT));
    assert_eq!(at(&fb, x + bx + bw, mid), px(OUTLINE));
    assert_eq!(at(&fb, x + bx + bw - 1, mid), px(BEVEL_SHADOW));
    // Shut down…: raised, not ringed.
    assert_eq!(at(&fb, x + sx - 1, mid), px(FACE));
    assert_eq!(at(&fb, x + sx, mid), px(BEVEL_LIGHT));
    // Text is drawn on both buttons, in ink (blended: some pixel is pure ink).
    for (lx, lw) in [(bx, bw), (sx, sw)] {
        let label = (y + by..y + by + bh)
            .flat_map(|yy| (x + lx + 1..x + lx + lw - 1).map(move |xx| (xx, yy)))
            .filter(|&(xx, yy)| at(&fb, xx, yy) != px(FACE))
            .count();
        assert!(label > 20, "{label}");
    }
    // The focus on Shut down… rings it instead of the default button.
    let mut f = form(Phase::Entry, "jeff", false);
    f.shutdown_focus = true;
    let fb = screen(&f, XRGB);
    assert_eq!(at(&fb, x + sx - 1, mid), px(OUTLINE));
    assert_eq!(at(&fb, x + bx - 1, mid), px(FACE));
    // The lock screen has it too.
    let fb = screen(&form(Phase::Entry, "jeff", true), XRGB);
    assert_eq!(at(&fb, x + sx, mid), px(BEVEL_LIGHT));
    // Not while checking: no buttons at all.
    let fb = screen(&form(Phase::Checking, "jeff", false), XRGB);
    assert_eq!(at(&fb, x + bx - 1, mid), px(FACE));
    assert_eq!(at(&fb, x + sx, mid), px(FACE));
}

/// V03-9: while locked the user field is fixed: a face-coloured well, no paper.
#[test]
fn the_locked_user_field_is_fixed() {
    let (x, y) = origin(W, H);
    let (fx, fy, fw, _) = USER_FIELD;
    let inside = (x + fx + fw - 4, y + fy + 6);
    let open = screen(&form(Phase::Entry, "jeff", false), XRGB);
    assert_eq!(at(&open, inside.0, inside.1), px(PAPER));
    let locked = screen(&form(Phase::Entry, "jeff", true), XRGB);
    assert_eq!(at(&locked, inside.0, inside.1), px(FACE));
    let (px_, py, pw, _) = PASSWORD_FIELD;
    assert_eq!(at(&locked, x + px_ + pw - 4, y + py + 6), px(PAPER));
}

/// The text path writes in the framebuffer's own channel order.
#[test]
fn the_form_follows_the_pixel_format() {
    let f = form(Phase::Refused, "jeff", false);
    let a = screen(&f, XRGB);
    let b = screen(&f, BGRX);
    let swap = |p: u32| (p & 0xff00) | (p >> 16 & 0xff) | (p & 0xff) << 16;
    assert!(a.iter().zip(&b).all(|(a, b)| swap(*a) == *b));
    assert_eq!(at(&b, 2, 2), BGRX.pixel(DESK.0, DESK.1, DESK.2));
}

/// Field values are drawn in the monospaced face and keep their last characters.
#[test]
fn field_values_keep_their_tail() {
    let cell = layout("M", Face::Mono, MONO_PX, 1).unwrap().width();
    let room = USER_FIELD.2 - 16;
    let long = "x".repeat(40) + "end";
    let t = tail(&long, room);
    assert!(t.ends_with("end"));
    assert_eq!(t.chars().count() as u32, room / cell);
    assert_eq!(tail("jeff", room), "jeff");
    assert!(fitted(&long, Face::Ui, UI_PX, 60).unwrap().width() <= 60);
}

fn chord(s: &mut State, codes: &[u16]) {
    let key = |code, value| InputEvent {
        time_ns: 7,
        kind: input::KEY,
        code,
        value,
    };
    for &c in codes {
        s.input(&key(c, 1));
    }
    for &c in codes.iter().rev() {
        s.input(&key(c, 0));
    }
}

/// The greeter on F6, ready and painted, with every console attached.
fn greeter() -> State {
    let mut s = State::new(Config {
        width: W,
        height: H - 30,
        full_height: H,
        log_frames: false,
        crash_key: false,
    });
    for n in [1u8, 2, 3, 4, 5, LOG_SCREEN] {
        assert_eq!(s.attach(100 + u64::from(n), n, [n; 16]), OK);
    }
    s.take();
    s.require_login();
    s.register_desktop().unwrap();
    s.login_reply(Message::signal(Kind::Ready, 0)).unwrap();
    chord(&mut s, &[usage::LEFT_CTRL, usage::LEFT_ALT, usage::F6]);
    s.take();
    s.login_painted();
    s
}

/// V03-1, V03-5 and D8: the login screen's bar shows `■ login` exactly when the status row
/// would (the form holds the screen), the layout F8 cycles, and no bar once the desktop is
/// open or a console is in front.
#[test]
fn the_bar_follows_the_form_and_the_layout() {
    let mut s = greeter();
    let bar = Bar::of(&s, "sumi", "Sat 6 Dec · 14:02").unwrap();
    assert_eq!(s.mark(DESKTOP), Mark::Login);
    assert!(bar.login);
    assert_eq!(bar.left_text(), "Sumi · sumi  ■ login");
    assert_eq!(bar.layout_text(), "F8 US QWERTY");
    assert_eq!(bar.clock_text(), "Sat 6 Dec · 14:02");
    chord(&mut s, &[0x41]); // F8
    assert_eq!(
        Bar::of(&s, "sumi", "").unwrap().layout_text(),
        "F8 US Dvorak"
    );
    s.login_painted();
    chord(&mut s, &[0x41]);
    assert_eq!(
        Bar::of(&s, "sumi", "").unwrap().layout_text(),
        "F8 US QWERTY"
    );
    // A console in front keeps its status row.
    chord(&mut s, &[usage::LEFT_CTRL, usage::LEFT_ALT, usage::F1]);
    assert!(Bar::of(&s, "sumi", "").is_none());
    chord(&mut s, &[usage::LEFT_CTRL, usage::LEFT_ALT, usage::F6]);
    s.take();
    s.login_painted();
    assert!(Bar::of(&s, "sumi", "").is_some());
    // Logged in: the form no longer holds the screen, so neither the bar nor `■ login`.
    for code in [4, usage::ENTER, 5, usage::ENTER] {
        chord(&mut s, &[code]);
    }
    let mut b = [0; CAP];
    s.login_message(&mut b).unwrap().unwrap();
    let mut m = Message::signal(Kind::Accepted, 1);
    m.name = "a";
    m.ticket = [101; 16];
    assert!(s.login_reply(m).unwrap());
    assert!(!s.protected());
    assert_ne!(s.mark(DESKTOP), Mark::Login);
    assert!(Bar::of(&s, "sumi", "").is_none());
    // Locked again: the bar is back with the locked user next to the clock.
    chord(&mut s, &[usage::LEFT_CTRL, usage::LEFT_ALT, 0x0f]);
    let bar = Bar::of(&s, "sumi", "Sat 6 Dec · 14:02").unwrap();
    assert!(bar.login);
    assert_eq!(bar.clock_text(), "a · Sat 6 Dec · 14:02");
}

/// The form's hit areas are its drawn fields and default button; the old layout button's
/// place takes no click (F8 changes the layout).
#[test]
fn clicks_follow_the_drawn_form() {
    let mut s = greeter();
    let (x, y) = origin(W, H);
    let mouse = |kind, code, value| InputEvent {
        time_ns: 9,
        kind,
        code,
        value,
    };
    let click = |s: &mut State, (cx, cy): (u32, u32)| {
        // Move from wherever the pointer is to (cx, cy) in one step each way.
        let (px, py) = s.greeter().unwrap().pointer.unwrap_or((W / 2, H / 2));
        s.input(&mouse(input::REL, 0, cx as i32 - px as i32));
        s.input(&mouse(input::REL, 1, cy as i32 - py as i32));
        assert_eq!(s.greeter().unwrap().pointer, Some((cx, cy)));
        s.input(&mouse(input::BUTTON, 1, 1));
        assert!(s.greeter().unwrap().held);
        s.input(&mouse(input::BUTTON, 1, 0));
        assert!(!s.greeter().unwrap().held);
    };
    click(&mut s, (x + PASSWORD_FIELD.0 + 5, y + PASSWORD_FIELD.1 + 5));
    assert!(s.form().unwrap().password);
    click(&mut s, (x + USER_FIELD.0 + 5, y + USER_FIELD.1 + 5));
    assert!(!s.form().unwrap().password);
    // Where the layout button was: nothing changes.
    click(&mut s, (x + 60, y + 140));
    let f = s.form().unwrap();
    assert_eq!(f.layout, "us");
    assert!(!f.password);
    // The default button moves on to the password, as Enter would with a name.
    chord(&mut s, &[4]);
    click(&mut s, (x + DEFAULT_BUTTON.0 + 4, y + DEFAULT_BUTTON.1 + 4));
    assert!(s.form().unwrap().password);
    // Shut down… (V03-3) opens `dispd`'s own box, `■ admin` in the bar; after that the
    // mouse does nothing (keys only, A7).
    let mut s = greeter();
    click(
        &mut s,
        (x + SHUTDOWN_BUTTON.0 + 4, y + SHUTDOWN_BUTTON.1 + 4),
    );
    let f = s.greeter().unwrap();
    assert_eq!(f.phase, Phase::Power);
    assert!(f.power.is_some());
    let bar = Bar::of(&s, "sumi", "").unwrap();
    assert!(bar.admin && !bar.login);
    assert_eq!(bar.left_text(), "Sumi · sumi  ■ admin");
    s.login_painted();
    let before = s.greeter().unwrap().pointer;
    s.input(&mouse(input::REL, 0, 30));
    assert_eq!(s.greeter().unwrap().pointer, before);
}

/// Phase 9.11 K1c: the Shut down… box takes the form's place, centred over the desk and
/// never over a picture of the locked desktop; the form's own frame is not drawn.
#[test]
fn the_shut_down_box_replaces_the_form_over_the_desk() {
    let mut f = form(Phase::Power, "jeff", true);
    f.power = Some(crate::state::PowerForm {
        admin: "root",
        on_admin: true,
        restart: false,
    });
    let fb = screen(&f, XRGB);
    let (bw, bh) = crate::adminbox::power_size();
    let area = H - 30;
    let (bx, by) = ((W - bw) / 2, (area - bh) / 2);
    assert_eq!(at(&fb, bx, by), px(OUTLINE));
    assert_eq!(at(&fb, bx + 15, by + 15), px(SEAL));
    let (user, _) = crate::adminbox::fields(1, bw);
    assert_eq!(
        at(&fb, bx + user.x + 3, by + user.y + 3),
        px(PAPER),
        "editable"
    );
    // The desk all round it (the login form's frame below centre is gone).
    let (x, y) = origin(W, H);
    assert_eq!(at(&fb, 2, 2), px(DESK));
    assert_eq!(at(&fb, x, y + BOX_H - 1), px(DESK));
    assert_eq!(at(&fb, bx - 3, by + bh / 2), px(DESK));
}

/// The bar draws the desktop look in its band only: face, the light top line, the seal
/// square of `■ login` only while it shows it, and the pointer's part over the band.
#[test]
fn the_bar_draws_in_its_band_only() {
    let top = H - 30;
    let mut text = Text::default();
    let mut bar = Bar {
        host: "sumi",
        login: false,
        admin: false,
        layout: "us",
        user: "",
        clock: "Sat 6 Dec · 14:02",
        notice: None,
        pointer: None,
    };
    let paint = |bar: &Bar<'_>, text: &mut Text| {
        let mut fb = vec![7; (W * H) as usize];
        draw_bar(bar, text, XRGB, &mut fb, W as usize, W, top);
        fb
    };
    let plain = paint(&bar, &mut text);
    assert!(plain[..(top * W) as usize].iter().all(|p| *p == 7));
    assert_eq!(at(&plain, W / 2, top), px(FACE));
    assert_eq!(at(&plain, W / 2, top + 1), px(BEVEL_LIGHT));
    assert_eq!(at(&plain, 26, top + 21), px(SEAL));
    // The date box is sunken at the right edge.
    assert_eq!(at(&plain, W - 5, top + 10), px(BEVEL_LIGHT));
    bar.login = true;
    let login = paint(&bar, &mut text);
    let seals = |fb: &[u32]| {
        (top..H)
            .flat_map(|y| (40..W / 2).map(move |x| (x, y)))
            .filter(|&(x, y)| at(fb, x, y) == px(SEAL))
            .count()
    };
    assert_eq!(seals(&plain), 0);
    assert_eq!(seals(&login), 81);
    bar.layout = "us-dvorak";
    assert_ne!(paint(&bar, &mut text), login);
    bar.pointer = Some(((300, top - 10), false));
    let fb = paint(&bar, &mut text);
    assert_eq!(at(&fb, 300, top - 10), 7);
    for dy in 10..pointer::HEIGHT {
        for dx in 0..pointer::WIDTH {
            if let Some(on) = pointer::sample(false, dx as u8, dy as u8) {
                let want = if on { INK } else { PAPER };
                assert_eq!(at(&fb, 300 + dx, top - 10 + dy), px(want));
            }
        }
    }
    // A short buffer is cut, not overrun.
    let mut short = vec![0; (W * (top + 5)) as usize];
    draw_bar(&bar, &mut text, XRGB, &mut short, W as usize, W, top);
}

/// Renders the greeter (entry, refused, locked, setup) at 1920 × 1200 and 1280 × 800 to
/// PNG files under `target/k1-captures/` for comparison with mockup 03:
/// `cargo test --manifest-path user-std/Cargo.toml -p dispd --lib captures -- --ignored`.
#[test]
#[ignore]
fn captures() {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/k1-captures");
    std::fs::create_dir_all(&dir).unwrap();
    for (w, h) in [(1920u32, 1200u32), (1280, 800)] {
        let mut power = form(Phase::PowerRefused, "jeff", true);
        power.power = Some(crate::state::PowerForm {
            admin: "root",
            on_admin: false,
            restart: false,
        });
        let cases: [(&str, Form<'_>, bool); 5] = [
            ("entry", form(Phase::Entry, "jeff", false), false),
            ("refused", form(Phase::Refused, "jeff", false), false),
            ("locked", form(Phase::Entry, "jeff", true), false),
            ("setup", form(Phase::Setup, "", false), false),
            ("shutdown", power, false),
        ];
        for (name, mut f, _) in cases {
            if name == "entry" {
                f.pointer = Some((w / 2 + 150, h / 2 + 135));
            }
            let mut fb = vec![0; (w * h) as usize];
            let mut text = Text::default();
            assert!(draw(&f, "sumi", &mut text, XRGB, &mut fb, w as usize, w, h));
            let bar = Bar {
                host: "sumi",
                login: f.power.is_none(),
                admin: f.power.is_some(),
                layout: f.layout,
                user: if f.locked { "jeff" } else { "" },
                clock: "Sat 6 Dec · 14:02",
                notice: None,
                pointer: f.pointer.map(|p| (p, false)),
            };
            draw_bar(&bar, &mut text, XRGB, &mut fb, w as usize, w, h - 30);
            let path = dir.join(format!("greeter-{name}-{w}x{h}.png"));
            std::fs::write(&path, png(&fb, w, h)).unwrap();
            println!("{}", path.display());
        }
    }
}

/// A stand-in for the desktop's last frame at `w` × `h` (the whole output): the desk, two
/// windows and the bar, roughly as mockup 13 lays them out.
fn sample_desktop(w: u32, h: u32) -> Vec<u32> {
    let mut fb = vec![px(DESK); (w * h) as usize];
    let mut rect = |x: u32, y: u32, rw: u32, rh: u32, c: Rgb| {
        for row in y..(y + rh).min(h) {
            for col in x..(x + rw).min(w) {
                fb[(row * w + col) as usize] = px(c);
            }
        }
    };
    let (tw, th) = (w * 50 / 100, h * 68 / 100);
    rect(60, 40, tw, th, OUTLINE);
    rect(61, 41, tw - 2, 22, TITLE_INACTIVE);
    rect(64, 66, tw - 8, th - 30, TERM_BG);
    let (dx, dy, dw, dh) = (w * 22 / 100, 90, w * 56 / 100, h * 72 / 100);
    rect(dx, dy, dw, dh, OUTLINE);
    rect(dx + 1, dy + 1, dw - 2, dh - 2, FACE);
    rect(dx + 4, dy + 4, dw - 8, 22, TITLE_ACTIVE);
    rect(dx + 11, dy + 11, 9, 9, SEAL);
    rect(dx + 4, dy + 60, dw - 8, dh - 64, PAPER);
    for i in 0..10 {
        rect(dx + 12, dy + 72 + 22 * i, dw / 3, 2, INK_DIM);
    }
    rect(0, h - 30, w, 30, FACE);
    rect(0, h - 29, w, 1, BEVEL_LIGHT);
    fb
}

/// Renders the admin box (one and three action rows) and the consent sheet over a sample
/// desktop frame, inside the rim, with the trusted row, as `dispd` paints them on F6 (phase
/// 9.11 K1, V13-1, V13-2, V13-4), plus the admin box over a console, at 1920 × 1200 and
/// 1280 × 800, to PNG files under `target/k1-captures/` for comparison with mockup 13:
/// `cargo test --manifest-path user-std/Cargo.toml -p dispd --lib dialog_captures -- --ignored`.
#[test]
#[ignore]
fn dialog_captures() {
    use crate::state::Asked;
    use sumi_proto::app::consent::{GEOMETRY, OVERLAY, Review, Token};
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/k1-captures");
    std::fs::create_dir_all(&dir).unwrap();
    let mut cache = sumi_glyphs::GlyphCache::new(crate::status::FONT, FONT_MONO_PX, XRGB);
    for (w, h) in [(1920u32, 1200u32), (1280, 800)] {
        let desk = sample_desktop(w, h);
        let read = |off: u64, b: &mut [u8]| -> Result<(), ()> {
            for (i, c) in b.as_chunks_mut::<4>().0.iter_mut().enumerate() {
                c.copy_from_slice(&desk[off as usize / 4 + i].to_ne_bytes());
            }
            Ok(())
        };
        let config = Config {
            width: w,
            height: h - 30,
            full_height: h,
            log_frames: false,
            crash_key: false,
        };
        let cases: [(&str, &str); 3] = [
            ("admin", "restart the driver for /dev/snd0 (HD Audio)"),
            (
                "admin-long",
                "set the groups of somebody to audio, video, admin, wheel, games, plugdev, \
                 netdev, scanner, lpadmin, users",
            ),
            ("consent", ""),
        ];
        for (name, action) in cases {
            let mut s = State::new(config);
            for n in [1u8, 2, 3, 4, 5, LOG_SCREEN] {
                assert_eq!(s.attach(100 + u64::from(n), n, [n; 16]), OK);
            }
            s.register_desktop().unwrap();
            chord(&mut s, &[usage::LEFT_CTRL, usage::LEFT_ALT, usage::F6]);
            s.take();
            s.sent_state();
            if name == "consent" {
                let review = Review {
                    token: Token {
                        session: 33,
                        number: 4,
                    },
                    rights: GEOMETRY | OVERLAY,
                    system: false,
                    code: [0x5a; 32],
                    name: "Snow",
                    id: "org.sumi.snow",
                    explanation: "Follow the active window",
                };
                s.review(review, cache.cell_size()).unwrap();
            } else {
                let asked = Asked {
                    program: "session 2".into(),
                    user: "jeff".into(),
                    action: action.into(),
                };
                assert_eq!(s.prompt(9, &[0; 16], asked), OK);
                s.input(&InputEvent {
                    time_ns: 8,
                    kind: input::KEY,
                    code: 0x04,
                    value: 1,
                });
            }
            assert!(s.rimmed());
            let mut fb = vec![0; (w * h) as usize];
            let mut frozen = crate::dialog::Frozen::default();
            assert_eq!(frozen.take(Some((w, h)), read), crate::dialog::Taken::Frame);
            assert!(frozen.paint(&mut fb, w as usize, XRGB, (w, h)));
            crate::dialog::rim(&mut fb, w as usize, XRGB, w, h, 0..h);
            let clock = "jeff · Sat 6 Dec · 14:02";
            let row = crate::status::row(&s, "sumi", clock);
            crate::status::draw(&row, &mut cache, &mut fb, w as usize, w, h - 30);
            crate::dialog::rim(&mut fb, w as usize, XRGB, w, h, h - 30..h);
            let mut text = Text::default();
            if let Some(view) = s.shown_box(DESKTOP) {
                crate::adminbox::draw(&view, &mut text, XRGB, &mut fb, w as usize, w, h - 30);
            }
            if let Some(c) = s.review_view() {
                assert!(c.draw(&mut text, XRGB, &mut fb, w as usize, (w, h)));
            }
            let path = dir.join(format!("{name}-{w}x{h}.png"));
            std::fs::write(&path, png(&fb, w, h)).unwrap();
            println!("{}", path.display());
        }
        // Over a console: the console stays visible behind the box.
        let mut s = State::new(config);
        for n in [1u8, 2, 3, 4, 5, LOG_SCREEN] {
            assert_eq!(s.attach(100 + u64::from(n), n, [n; 16]), OK);
        }
        s.take();
        let asked = Asked {
            program: "session 1".into(),
            user: "jeff".into(),
            action: "run devctl list as root".into(),
        };
        assert_eq!(s.prompt(9, &[0; 16], asked), OK);
        let mut fb = vec![px(TERM_BG); (w * h) as usize];
        for i in 0..20u32 {
            for x in 8..(8 + 9 * (20 + (i * 7) % 50)).min(w) {
                for y in 8 + 18 * i + 4..8 + 18 * i + 12 {
                    fb[(y * w + x) as usize] = px(TERM_FG);
                }
            }
        }
        let row = crate::status::row(&s, "sumi", "Sat 6 Dec · 14:02");
        crate::status::draw(&row, &mut cache, &mut fb, w as usize, w, h - 30);
        let mut text = Text::default();
        let view = s.shown_box(1).unwrap();
        crate::adminbox::draw(&view, &mut text, XRGB, &mut fb, w as usize, w, h - 30);
        crate::dialog::rim(&mut fb, w as usize, XRGB, w, h, 0..h);
        let path = dir.join(format!("admin-console-{w}x{h}.png"));
        std::fs::write(&path, png(&fb, w, h)).unwrap();
        println!("{}", path.display());
    }
}

/// A minimal PNG (RGB, stored deflate blocks) of an XRGB buffer: no crate needed.
fn png(fb: &[u32], w: u32, h: u32) -> Vec<u8> {
    fn crc(data: &[u8]) -> u32 {
        let mut c = !0u32;
        for &b in data {
            c ^= u32::from(b);
            for _ in 0..8 {
                c = if c & 1 != 0 {
                    0xEDB8_8320 ^ (c >> 1)
                } else {
                    c >> 1
                };
            }
        }
        !c
    }
    fn chunk(out: &mut Vec<u8>, kind: &[u8; 4], data: &[u8]) {
        out.extend((data.len() as u32).to_be_bytes());
        let mut body = kind.to_vec();
        body.extend_from_slice(data);
        out.extend(&body);
        out.extend(crc(&body).to_be_bytes());
    }
    let mut raw = Vec::with_capacity(((w * 3 + 1) * h) as usize);
    for row in fb.chunks(w as usize) {
        raw.push(0);
        for p in row {
            raw.extend([(p >> 16) as u8, (p >> 8) as u8, *p as u8]);
        }
    }
    let mut z = vec![0x78, 0x01];
    let blocks: Vec<&[u8]> = raw.chunks(65535).collect();
    for (i, b) in blocks.iter().enumerate() {
        z.push(u8::from(i + 1 == blocks.len()));
        z.extend((b.len() as u16).to_le_bytes());
        z.extend((!(b.len() as u16)).to_le_bytes());
        z.extend_from_slice(b);
    }
    let (mut a, mut b) = (1u32, 0u32);
    for &x in &raw {
        a = (a + u32::from(x)) % 65521;
        b = (b + a) % 65521;
    }
    z.extend((b << 16 | a).to_be_bytes());
    let mut out = b"\x89PNG\r\n\x1a\n".to_vec();
    let mut ihdr = Vec::new();
    ihdr.extend(w.to_be_bytes());
    ihdr.extend(h.to_be_bytes());
    ihdr.extend([8, 2, 0, 0, 0]);
    chunk(&mut out, b"IHDR", &ihdr);
    chunk(&mut out, b"IDAT", &z);
    chunk(&mut out, b"IEND", &[]);
    out
}

/// A scheduled power action's countdown reads in the bar's face (with its fallback).
#[test]
fn the_countdown_glyphs_are_in_the_fonts() {
    for s in [
        "⏻ off 14:05 · 1:00",
        "↻ reboot 14:05 · 1:00",
        "■",
        "•",
        "…",
        "–",
    ] {
        assert_eq!(layout(s, Face::Ui, UI_PX, 1).unwrap().missing(), 0, "{s}");
    }
}
