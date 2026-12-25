//! Protected review, drawn from the broker's checked request. Geometry
//! used for hit testing is exactly the geometry used to paint buttons.
//!
//! Phase 9.11 K1 (V13-4, decision 3): the sheet looks like the admin box of mockup 13, a
//! desktop window's frame with its heading in the title bar, labels in Plex Sans and what the
//! request names in Mono (decision 10). Lines are counted in the Mono cells they were checked
//! in, so nothing the request names is cut. It keeps its own "■ app permissions" mark and its
//! pointer answers inside it; the program draws the rim and, behind it, the frozen copy of
//! the desktop's frame from the dialog's first F6 paint (`State::rimmed`,
//! [`crate::dialog::Frozen`], phase 9.11 K1d).
use super::*;
use crate::paint::{Align, MONO, Page, UI, rgb};
use sumi_proto::window::watch::{CAPTURE, ReviewWatch, Watch};
#[cfg(test)]
mod tests;
use sumi_blit::Format;
use sumi_gfx::text::Text;
use sumi_proto::app::consent::{BACKGROUND, Choice, GEOMETRY, OVERLAY, Review, Token};
use sumi_style::{INK, INK_DIM, PAPER};
const LABELS: [(&str, Choice, u16); 4] = [
    ("Cancel (Esc)", Choice::Cancel, 0x29),
    ("Deny (D)", Choice::Deny, 7),
    ("Allow once (O)", Choice::Once, 0x12),
    ("Remember (R)", Choice::Remember, 0x15),
];
use sumi_proto::app::consent::picker::{Pick, Purpose};
type Buttons = &'static [(&'static str, Choice, u16)];
const OPEN: Buttons = &[
    LABELS[0],
    ("Open 1", Choice::Once, 0x1e),
    ("Open 2", Choice::Remember, 0x1f),
];
const NEXT: (&str, Choice, u16) = ("Next (N)", Choice::Deny, 0x11);
const SAVE: Buttons = &[LABELS[0], ("Save (S)", Choice::Once, 0x16)];
const REPLACE: Buttons = &[LABELS[0], ("Replace (R)", Choice::Once, 0x15)];
/// How a line of the sheet is drawn.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    /// The sheet's own words, in Plex Sans.
    Text,
    /// What the request names (an ID, a file, an app), in Mono: never cut.
    Value,
    /// A dim label.
    Dim,
}
use Kind::{Dim, Text as Plain, Value};
type Lines = Vec<(String, Kind)>;
pub struct Consent {
    pub token: Token,
    watch: Option<(u64, Watch)>,
    lines: Lines,
    cell: (u32, u32),
    buttons: Vec<Rect>,
    labels: Buttons,
    frame: Rect,
    x: u32,
    y: u32,
    pressed: Option<Choice>,
    armed: Option<u64>,
    dirty: bool,
}
fn fit(text: &str, n: usize) -> String {
    if text.chars().count() <= n {
        return text.into();
    }
    let mut line: String = text.chars().take(n - 1).collect();
    line.push('…');
    line
}
impl Consent {
    fn new(q: Review<'_>, area: Rect, cell: (u32, u32)) -> Option<Self> {
        let (cw, ch) = cell;
        if cw < 4 || ch < 8 || area.w / cw < 68 || area.h / ch < 17 {
            return None;
        }
        let cols = 72.min(area.w / cw - 2);
        let content = cols as usize - 6;
        // Never truncate the stable application ID. A request that will not
        // fit the protected area is refused before acquiring input.
        let mut lines: Lines = vec![
            ("Application permissions".into(), Plain),
            (String::new(), Plain),
            (fit(q.name, content), Plain),
        ];
        for part in q.id.as_bytes().chunks(content) {
            lines.push((std::str::from_utf8(part).ok()?.into(), Value));
        }
        let digest = q.code[..8]
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect::<String>();
        let origin = if q.system {
            "System installation"
        } else {
            "Personal installation"
        };
        lines.push((format!("{origin}   ·   Code {digest}"), Plain));
        lines.push((String::new(), Plain));
        for (bit, label) in [
            (OVERLAY, "Draw above ordinary windows without taking input"),
            (
                GEOMETRY,
                "Read all window positions, sizes and stacking order",
            ),
            (BACKGROUND, "Draw on the desktop behind ordinary windows"),
        ] {
            if q.rights & bit != 0 {
                lines.push((format!("•  {label}"), Plain))
            }
        }
        lines.push((String::new(), Plain));
        lines.push(("Explanation supplied by the app".into(), Dim));
        lines.push((fit(q.explanation, content), Plain));
        Self::layout(q.token, lines, area, cell, &LABELS)
    }
    fn picker(q: Pick<'_>, area: Rect, cell: (u32, u32)) -> Option<Self> {
        let mut lines: Lines = vec![
            ("Documents".into(), Plain),
            (q.app.into(), Value),
            (String::new(), Plain),
        ];
        let labels = match q.purpose {
            Purpose::Open { second } => {
                lines.push(("Choose one file to open for reading".into(), Plain));
                lines.push((format!("1   {}", q.first), Value));
                lines.push((format!("2   {second}"), Value));
                OPEN
            }
            Purpose::Page {
                second,
                number,
                count,
            } => {
                lines.push((
                    format!("Open for reading    Page {number} of {count}"),
                    Plain,
                ));
                lines.push((format!("1   {}", q.first), Value));
                if let Some(name) = second {
                    lines.push((format!("2   {name}"), Value))
                }
                const SINGLE: Buttons = &[OPEN[0], OPEN[1]];
                const SINGLE_MORE: Buttons = &[OPEN[0], OPEN[1], NEXT];
                const MORE: Buttons = &[OPEN[0], OPEN[1], OPEN[2], NEXT];
                match (count > 1, second.is_some()) {
                    (false, false) => SINGLE,
                    (false, true) => OPEN,
                    (true, false) => SINGLE_MORE,
                    (true, true) => MORE,
                }
            }
            Purpose::Create => {
                lines.push(("Save a new file".into(), Plain));
                lines.push((q.first.into(), Value));
                SAVE
            }
            Purpose::Replace => {
                lines.push(("Replace this existing file?".into(), Plain));
                lines.push((q.first.into(), Value));
                lines.push(("The previous contents will be lost.".into(), Plain));
                REPLACE
            }
        };
        Self::layout(q.token, lines, area, cell, labels)
    }
    fn layout(
        token: Token,
        lines: Lines,
        area: Rect,
        cell: (u32, u32),
        labels: Buttons,
    ) -> Option<Self> {
        let (cw, ch) = cell;
        if cw < 4 || ch < 8 || area.w / cw < 68 || area.h / ch < 17 {
            return None;
        }
        let cols = 72.min(area.w / cw - 2);
        if lines
            .iter()
            .any(|(line, _)| line.chars().count() > cols as usize - 6)
        {
            return None;
        }
        let w = cols * cw;
        let h = (lines.len() as u32 + 6) * ch;
        if h > area.h {
            return None;
        }
        let frame = Rect {
            x: (area.w - w) / 2,
            y: (area.h - h) / 2,
            w,
            h,
        };
        let step = (w - 4 * cw) / labels.len() as u32;
        let buttons = (0..labels.len())
            .map(|i| Rect {
                x: frame.x + 2 * cw + i as u32 * step,
                y: frame.y + h - 4 * ch,
                w: step - cw,
                h: 2 * ch,
            })
            .collect();
        Some(Self {
            token,
            watch: None,
            labels,
            lines,
            cell,
            buttons,
            frame,
            x: area.w / 2,
            y: frame.y + h - 5 * ch,
            pressed: None,
            armed: None,
            dirty: true,
        })
    }
    fn hit(&self) -> Option<Choice> {
        self.buttons
            .iter()
            .position(|b| {
                self.x >= b.x && self.x < b.x + b.w && self.y >= b.y && self.y < b.y + b.h
            })
            .map(|i| self.labels[i].1)
    }
    /// Paints the sheet into `dst` (the `width` × `height` output, rows of `stride` pixels,
    /// in `format`) if it changed: only its frame is touched. Whether it painted.
    pub fn draw(
        &mut self,
        text: &mut Text,
        format: Format,
        dst: &mut [u32],
        stride: usize,
        (width, height): (u32, u32),
    ) -> bool {
        if !self.dirty {
            return false;
        }
        let Some(mut p) = Page::new(dst, stride, width, height, format, text) else {
            return false;
        };
        self.dirty = false;
        let (cw, ch) = self.cell;
        let f = self.frame;
        let (heading, body) = self
            .lines
            .split_first()
            .map_or(("", &[][..]), |(h, b)| (&h.0, b));
        p.window((f.x, f.y, f.w, f.h), heading);
        let x = f.x + 3 * cw;
        let room = f.w.saturating_sub(6 * cw);
        for (row, (line, kind)) in body.iter().enumerate() {
            let (face, ink) = match kind {
                Plain => (UI, INK),
                Value => (MONO, INK),
                Dim => (UI, INK_DIM),
            };
            p.text(
                (x, f.y + (2 + row as u32) * ch, room, ch),
                line,
                face,
                rgb(ink),
                Align::Left,
            );
        }
        let hit = self.hit();
        for (b, (label, choice, _)) in self.buttons.iter().zip(self.labels) {
            p.button((b.x, b.y, b.w, b.h), label, false, hit == Some(*choice));
        }
        // The desktop's arrow (V03-4), its hotspot the top left pixel: ink with paper edges.
        // Clipped to the sheet's frame: only the frame is repainted, and below it lies the
        // trusted row.
        let (fr, fb) = (f.x + f.w, f.y + f.h);
        for dy in 0..sumi_style::pointer::HEIGHT {
            for dx in 0..sumi_style::pointer::WIDTH {
                let (x, y) = (self.x.saturating_add(dx), self.y.saturating_add(dy));
                if x < f.x || x >= fr || y < f.y || y >= fb {
                    continue;
                }
                if let Some(on) = sumi_style::pointer::sample(false, dx as u8, dy as u8) {
                    p.rect(x, y, 1, 1, if on { INK } else { PAPER });
                }
            }
        }
        true
    }
    /// The pointer's hotspot, where the arrow is drawn.
    pub fn pointer(&self) -> (u32, u32) {
        (self.x, self.y)
    }
    /// Since when it can be seen.
    pub(super) fn since(&self) -> Option<u64> {
        self.armed
    }
    pub fn needs_arm(&self) -> bool {
        self.armed.is_none()
    }
    pub fn arm(&mut self, now: u64) {
        if self.armed.is_none() {
            self.armed = Some(now)
        }
    }
}
impl State {
    /// The caller can still owe a consent reply while waiting for a
    /// private reader. Only an active review has an input deadline.
    pub fn interaction_deadline(&self, display: u64, review: Option<u64>) -> u64 {
        review
            .filter(|_| self.reviewing())
            .into_iter()
            .chain(self.login_deadline())
            .chain(self.start_deadline())
            .fold(display, u64::min)
    }
    pub fn reviewing(&self) -> bool {
        self.consent.is_some()
    }
    pub fn review(&mut self, q: Review<'_>, cell: (u32, u32)) -> Result<(), Status> {
        self.present_review(Consent::new(q, self.whole(), cell))
    }
    pub fn review_watch(
        &mut self,
        conn: u64,
        q: ReviewWatch,
        cell: (u32, u32),
    ) -> Result<(), Status> {
        let token = Token {
            session: q.session,
            number: q.number,
        };
        let action = if q.watch.operation == CAPTURE {
            "Capture the contents of one window"
        } else {
            "Run commands allowed by one window"
        };
        let lines: Lines = vec![
            ("Sensitive access".into(), Plain),
            (String::new(), Plain),
            (action.into(), Plain),
            (format!("Requester   {}", q.requester), Value),
            (format!("Target      {}", q.destination), Value),
            (
                format!("Window {} to window {}", q.watch.owner, q.watch.target),
                Plain,
            ),
            (String::new(), Plain),
            (
                "Stop with Ctrl+Alt+Esc or by switching consoles".into(),
                Dim,
            ),
        ];
        let mut form =
            Consent::layout(token, lines, self.whole(), cell, &LABELS[..3]).ok_or(UNSUPPORTED)?;
        form.watch = Some((conn, q.watch));
        self.present_review(Some(form))
    }
    pub fn picker(&mut self, q: Pick<'_>, cell: (u32, u32)) -> Result<(), Status> {
        self.present_review(Consent::picker(q, self.whole(), cell))
    }
    fn present_review(&mut self, form: Option<Consent>) -> Result<(), Status> {
        if self.protected()
            || self.front != DESKTOP
            || !self.has_desktop()
            || self.boxed(DESKTOP)
            || self.reviewing()
        {
            return Err(BUSY);
        }
        self.consent = Some(form.ok_or(UNSUPPORTED)?);
        self.unread = true;
        self.reset_desktop();
        self.out.push(Action::Clear);
        self.out.push(Action::Row);
        Ok(())
    }
    /// The program painted the backdrop of the protected screen (the frozen copy of the
    /// desktop's frame and the rim, [`crate::dialog::Frozen`]) over whatever was there: the
    /// sheet must be painted again, even if nothing in it changed. The backdrop can be painted
    /// twice for one review (after the GPU's blank and again for the review's queued `Clear`),
    /// and without this the second one left only the rim on the screen.
    pub fn backdrop_painted(&mut self) {
        if let Some(c) = self.consent.as_mut() {
            c.dirty = true;
        }
    }
    pub fn review_view(&mut self) -> Option<&mut Consent> {
        self.consent.as_mut()
    }
    pub fn end_review(&mut self, choice: Choice) {
        if let Some(review) = self.consent.take() {
            self.hide_private_input();
            self.reset_desktop();
            if choice == Choice::Once
                && let Some((id, w)) = review.watch
            {
                self.begin_watch(id, w)
            }
            self.out.push(Action::Consent {
                token: review.token,
                choice,
            });
            self.out.push(Action::Clear);
            self.out.push(Action::Row);
        }
    }
    /// Only one caller can own consent. Drain its answer synchronously
    /// before releasing the slot, including a decision queued while an
    /// upload was pending. Tokens are local to the caller and can recur.
    pub fn review_caller_gone(&mut self) {
        self.cancel_review();
        self.out.retain(|a| !matches!(a, Action::Consent { .. }));
    }
    /// The review ends, and not by a key or a click for it.
    pub fn cancel_review(&mut self) {
        if self.reviewing() {
            self.drop_review();
            self.gone_by_itself();
        }
    }
    /// The review ends as something else takes its place.
    pub(super) fn drop_review(&mut self) {
        self.end_review(Choice::Cancel)
    }
    pub(super) fn review_key(&mut self, e: &InputEvent) {
        if !self
            .consent
            .as_ref()
            .is_some_and(|c| c.armed.is_some_and(|t| e.time_ns > t))
        {
            self.missed(e.code);
            return;
        }
        if self.mods.bits() != 0 {
            return;
        }
        if let Some((_, choice, _)) = self
            .consent
            .as_ref()
            .unwrap()
            .labels
            .iter()
            .find(|(_, _, key)| *key == e.code)
        {
            self.end_review(*choice)
        }
    }
    pub(super) fn review_pointer(&mut self, e: &InputEvent) {
        let feels = self.box_feels(e.time_ns);
        let Some(c) = self.consent.as_mut() else {
            return;
        };
        if !c.armed.is_some_and(|t| e.time_ns > t) {
            return;
        }
        let moved = |v: u32, max: u32| v.saturating_add_signed(e.value).min(max - 1);
        match (e.kind, e.code, e.value) {
            (input::REL, 0, _) => {
                c.x = moved(c.x, self.config.width).clamp(c.frame.x + 7, c.frame.x + c.frame.w - 8);
                c.dirty = true
            }
            (input::REL, 1, _) => {
                c.y =
                    moved(c.y, self.config.height).clamp(c.frame.y + 7, c.frame.y + c.frame.h - 8);
                c.dirty = true
            }
            (input::BUTTON, 1, 1) => c.pressed = c.hit().filter(|_| feels),
            (input::BUTTON, 1, 0) => {
                if let Some(choice) = c.pressed.take()
                    && c.hit() == Some(choice)
                {
                    self.end_review(choice)
                }
            }
            _ => (),
        }
    }
}
