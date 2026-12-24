use super::*;
use sumi_exchange::{semantics::Surface, wire::channel};
use sumi_gfx::{Canvas, Format, appearance::Appearance, text::Text};
use sumi_proto::{BAD_MESSAGE, Status, from_error, screen::mods, window::*};
use sumi_rt::{
    SIG_PEER_CLOSED, SIG_READABLE, WAIT_FOREVER, bootstrap, deadline_after, port_create, port_wait,
    wait_async,
};
use sumi_ui::Edit;
use sumi_ui::{Direction, semantics::Publisher};
use sumi_window::{Event, Window as Client};
fn button(id: u64) -> Option<Purpose> {
    match id {
        OPEN => Some(Purpose::Open),
        SAVE => Some(Purpose::SaveAs),
        _ => None,
    }
}
fn input(e: &mut Editor, k: &LocalInput) -> Option<Purpose> {
    if k.kind == BUTTON && k.code == 1 {
        let (x, y) = k.position?;
        if k.value == 1 {
            e.tree.press(x, y)
        } else if k.value == 0 {
            e.tree.release(x, y);
        }
    }
    if k.kind == BUTTON && k.code == 3 && k.value == 1 {
        return Some(Purpose::Primary);
    }
    if k.kind != KEY || !matches!(k.value, 1 | 2) {
        return None;
    }
    if k.mods == mods::SUPER && k.value == 1 {
        return match k.code {
            4 => {
                e.edit(Edit::SelectAll);
                None
            }
            6 => Some(Purpose::Copy),
            0x1b => Some(Purpose::Cut),
            0x19 => Some(Purpose::Paste),
            0x12 => Some(Purpose::Open),
            0x16 => Some(Purpose::SaveAs),
            _ => None,
        };
    }
    if k.mods & !mods::SHIFT != 0 {
        return None;
    }
    let shift = k.mods == mods::SHIFT;
    match k.code {
        0x2b => {
            e.tree.traverse(shift);
        }
        0x28 if !shift => return button(e.tree.focused()?),
        0x2a => e.edit(Edit::Backspace),
        0x4c => e.edit(Edit::Delete),
        0x4a => e.edit(Edit::Move(Direction::Home, shift)),
        0x4d => e.edit(Edit::Move(Direction::End, shift)),
        0x50 => e.edit(Edit::Move(Direction::Left, shift)),
        0x4f => e.edit(Edit::Move(Direction::Right, shift)),
        _ => {}
    }
    None
}
pub fn run() -> Result<(), Status> {
    let mut boot = bootstrap();
    let h = boot.take("exchange").ok_or(BAD_MESSAGE)?;
    let (issuer, Message::Start(session)) =
        channel::receive(h, None, deadline_after(8_000_000_000)).map_err(|_| BAD_MESSAGE)?
    else {
        return Err(BAD_MESSAGE);
    };
    let send = |m| channel::send(h, &m).map_err(|_| BAD_MESSAGE);
    let mut win = Client::connect(
        boot.take("window").ok_or(BAD_MESSAGE)?,
        "Sumi  /  Editor",
        480,
        164,
    )?;
    let (generation, window) = win.identity();
    let mut lifecycle = sumi_app::Dispatcher::<()>::new(sumi_app::Launch {
        generation,
        window,
        reason: sumi_proto::app::Intent::Direct,
        instance: None,
    });
    while let Some(e) = lifecycle.poll() {
        lifecycle.default_action(&e);
    }
    let mut publisher = Publisher::new(Surface {
        session,
        generation,
        window,
    });
    let mut editor = Editor::new();
    let mut text = Text::default();
    let style = Appearance::new(session).snapshot();
    let port = port_create().map_err(from_error)?;
    let mut config = None;
    let mut focus = None;
    let mut dirty = true;
    let mut action = None;
    let mut click = None;
    let mut published = None;

    let mut ready = false;
    let mut applied = false;
    let mut frame = None;
    let mut receive = false;
    let mut arm = true;
    let mut watch = true;
    loop {
        if receive {
            receive = false;
            let (_, msg) = channel::receive(h, Some(issuer), deadline_after(1_000_000_000))
                .map_err(|_| BAD_MESSAGE)?;
            match msg {
                Message::Document(s) => {
                    editor.open(&s).ok_or(BAD_MESSAGE)?;
                }
                Message::Fetch(id) => send(Message::Data(
                    id,
                    editor.clipboard.clone().ok_or(BAD_MESSAGE)?,
                ))?,
                Message::Insert(id, s) => {
                    if focus.is_none()
                        || editor.tree.focused() != Some(FIELD)
                        || editor.tree.edit(Edit::Insert(&s)).is_err()
                    {
                        send(Message::Cancelled)?
                    } else {
                        editor
                            .model
                            .document
                            .replace(editor.tree.value(FIELD).unwrap())
                            .map_err(|_| BAD_MESSAGE)?;
                        editor.refresh();
                        send(Message::Accepted(id))?
                    }
                }
                Message::Offered(_) => editor.offered(true),
                Message::Saved => {
                    editor.complete(ResultCode::Saved).ok_or(BAD_MESSAGE)?;
                    if applied {
                        send(Message::Applied)?;
                        applied = false
                    }
                }
                Message::Cancelled | Message::Denied => {
                    editor.offered(false);
                    if editor.model.pending.is_some() {
                        editor.complete(ResultCode::Cancelled).ok_or(BAD_MESSAGE)?;
                    }
                    applied = false;
                }
                Message::Perform(s) => {
                    if focus.is_some()
                        && let Ok(Some(SAVE)) = publisher.receive(&mut editor.tree, s)
                        && editor.command(0x16) == Some(Command::Save)
                    {
                        applied = true;
                        send(editor.save().ok_or(BAD_MESSAGE)?)?;
                    } else {
                        send(Message::Denied)?
                    }
                }
                _ => return Err(BAD_MESSAGE),
            }
            dirty = true;
        }
        while let Some(ev) = win.poll()? {
            match ev {
                Event::Configure(c) => {
                    lifecycle.configured(&c);
                    config = Some(c);
                    dirty = true
                }
                Event::Activity(a) => {
                    lifecycle.activity(&a);
                }
                Event::Focus(f) => {
                    if !win.tracks_activity() {
                        lifecycle.focus(f.focused)
                    }
                    focus = f.focused.then_some(f.epoch);
                    editor.cancel_cut();
                    editor.tree.reset();
                    action = None;
                    click = None;
                    dirty = true
                }
                Event::Input(i) if focus == Some(i.epoch) => {
                    for k in &i.events {
                        if k.kind == BUTTON && k.code == 1 && k.value == 0 {
                            if let (Some(g), Some((x, y))) = (click.take(), k.position)
                                && let Some(id) = editor.tree.release(x, y)
                                && let Some(purpose) = button(id)
                            {
                                let (epoch, serial) = g;
                                for m in editor.physical(Evidence {
                                    purpose,
                                    epoch,
                                    serial,
                                }) {
                                    send(m)?
                                }
                            }
                        } else {
                            let a = input(&mut editor, k);
                            if k.value == 1 && (k.kind == BUTTON || k.kind == KEY && k.code < 0xe0)
                            {
                                action = Some((a, k.kind == BUTTON && k.code == 1))
                            }
                        }
                    }
                    dirty = true;
                }
                Event::Gesture(g) if focus == Some(g.epoch) => {
                    if let Some((purpose, pointer)) = action.take() {
                        if pointer {
                            click = Some((g.epoch, g.serial))
                        }
                        if let Some(purpose) = purpose {
                            for m in editor.physical(Evidence {
                                purpose,
                                epoch: g.epoch,
                                serial: g.serial,
                            }) {
                                send(m)?
                            }
                            dirty = true
                        }
                    }
                }
                Event::Text(t) if focus == Some(t.epoch) => {
                    for edit in t.edits {
                        match edit.kind {
                            COMMIT_TEXT => editor.edit(Edit::Insert(&edit.text)),
                            PREEDIT => editor.edit(Edit::Preedit(&edit.text)),
                            CANCEL_TEXT => editor.tree.reset(),
                            _ => return Err(BAD_MESSAGE),
                        }
                    }
                    dirty = true;
                }
                Event::FrameDone(d) => {
                    lifecycle.opened();
                    if frame == Some(d.commit) {
                        frame = None;
                        if focus.is_some() && !dirty {
                            // Initial focus precedes mapping. The server requires
                            // the first frame to be visible before accepting text.
                            if !ready {
                                match win.set_text_input(true) {
                                    Ok(()) => {}
                                    Err(sumi_proto::UNAVAILABLE) if win.connected() => {
                                        dirty = false;
                                        continue;
                                    }
                                    Err(e) => return Err(e),
                                }
                            }
                            let snap = publisher.publish(&editor.tree).map_err(|_| BAD_MESSAGE)?;
                            // The focus does not raise the revision, but readers follow it.
                            let now = Some((snap.revision, editor.tree.focused()));
                            if published != now {
                                send(Message::Publish(snap.clone()))?;
                                published = now
                            }
                            if !ready {
                                send(Message::Ready)?;
                                ready = true
                            }
                        }
                    }
                }
                Event::Discarded(_) | Event::Redraw => dirty = true,
                Event::Close => lifecycle.close(),
                _ => {}
            }
        }
        if lifecycle.key_window() == Some(window) && lifecycle.responder() != editor.tree.focused()
        {
            lifecycle.set_responder(window, editor.tree.focused());
        }
        while let Some(e) = lifecycle.poll() {
            match e {
                sumi_app::Event::ShouldClose(token)
                    if editor.model.document.dirty() || editor.model.document.saving() =>
                {
                    lifecycle.decide(token, sumi_app::Vote::Cancel);
                    editor
                        .tree
                        .set_label(STATUS, "Unsaved changes    Super+S  Save")
                        .map_err(|_| BAD_MESSAGE)?;
                    dirty = true;
                }
                sumi_app::Event::WillClose => {
                    win.destroy()?;
                    lifecycle.destroyed();
                    while let Some(e) = lifecycle.poll() {
                        lifecycle.default_action(&e)
                    }
                    if !lifecycle.ended() {
                        return Err(BAD_MESSAGE);
                    }
                    send(Message::End)?;
                    return Ok(());
                }
                _ => lifecycle.default_action(&e),
            }
        }
        let active = focus.is_some();
        if dirty
            && let Some(c) = config.as_ref()
            && win.prepare(c.serial)?
            && let Some(mut f) = win.frame()
        {
            editor
                .tree
                .layout(c.width, c.height, c.scale, &style)
                .map_err(|_| BAD_MESSAGE)?;
            let w = c.width * u32::from(c.scale);
            let h = c.height * u32::from(c.scale);
            let mut canvas = Canvas::new(f.pixels(), w, h, w as usize, c.scale, Format::Opaque)
                .map_err(|_| BAD_MESSAGE)?;
            editor
                .tree
                .paint(&mut canvas, &mut text, &style, active, |_, _, _| {})
                .map_err(|_| BAD_MESSAGE)?;
            frame = match f.commit() {
                Ok(id) => Some(id),
                // A protected chooser can suspend presentation between input and commit.
                // Wait for redraw, focus or configure instead of spinning on a hidden seat.
                Err(sumi_proto::UNAVAILABLE) if win.connected() => None,
                Err(status) => return Err(status),
            };
            dirty = false;
            continue;
        }
        if arm {
            win.arm(port, 1)?;
            arm = false
        }
        if watch {
            wait_async(h, SIG_READABLE | SIG_PEER_CLOSED, port, 2).map_err(from_error)?;
            watch = false
        }
        match port_wait(port, WAIT_FOREVER).map_err(from_error)?.key {
            1 => arm = true,
            2 => {
                receive = true;
                watch = true
            }
            _ => return Err(BAD_MESSAGE),
        }
    }
}
