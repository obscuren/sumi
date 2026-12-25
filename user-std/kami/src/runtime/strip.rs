//! What Kami says when a copy or a paste came to nothing. Nobody would know otherwise: an app learns only
//! that it was refused, and for a moment most keys behind a lost paste do nothing, see [`lost`].
//!
//! It is a strip over the window and no element of it. So it moves nothing, and no app can take it away or
//! write in it. It says what did not happen and never why, nor what text or which program that was about.
//! What is said, and how long, is in `sumi_window::strip`.
use super::*;
use sumi_gfx::text::{Face, layout, wrap};
use sumi_window::strip::Nothing;

/// The mark at the side where the text starts.
const MARK: u32 = 4;

fn text(says: Nothing) -> &'static str {
    match says {
        Nothing::Pasted => "Nothing was pasted. Press Super+V again.",
        Nothing::Copied => "Nothing was copied.",
    }
}
/// The part that is never left out.
fn first(says: Nothing) -> &'static str {
    let end = text(says).find('.').map_or(0, |at| at + 1);
    &text(says)[..end]
}
/// The strip as it is in the window of now.
pub(super) struct Laid {
    pub place: Rect,
    lines: Vec<&'static str>,
    line_height: u32,
}
impl Scene {
    /// A copy or a cut has put nothing on the clipboard.
    pub(super) fn copy_lost(&mut self, now: u64) {
        let held_back = self.held_back(now);
        self.strip.say(Nothing::Copied, held_back)
    }
    /// It went through after all, or the next one did.
    pub(super) fn not_nothing(&mut self, what: Nothing) {
        self.strip.went_through(what)
    }
    /// Call `tick` then, also if nothing else happens.
    pub(super) fn wake_at(&self) -> u64 {
        self.strip.ends(0)
    }
    pub(super) fn tick(&mut self, now: u64) {
        self.strip.tick(now, 0)
    }
    /// What is there cannot be seen, so a press is not for that.
    pub(super) fn under_strip(&self, (x, y): (i32, i32)) -> bool {
        let place = self.strip.place();
        place.is_some_and(|place| crosses(*place, Rect::new(x, y, 1, 1)))
    }
    pub(super) fn strip_clicked(&mut self, pressed: u64) {
        self.strip.clicked(pressed)
    }
    /// For a description, which gives all of the text.
    pub(crate) fn strip_told(&self) -> Option<(String, Rect)> {
        let says = self.strip.says()?;
        Some((text(says).into(), self.lay_strip()?.place))
    }
    /// The places where the strip would be in the way: what has the focus, as the next key is for that,
    /// the open dialog, the open menu, and all that a press on something here waits for. The person reads
    /// that before they press. A paragraph with the focus is only read too, so it can be left out.
    fn taken(&self, paragraph: bool) -> Vec<Rect> {
        let views = &self.controls.views;
        let mut keys = BTreeSet::<Id>::new();
        for v in views.values() {
            keys.extend(v.with.iter().chain(v.after.iter().map(|(key, _)| key)));
        }
        let read = views
            .iter()
            .filter(|(_, v)| v.version.is_some() || v.key.is_some_and(|key| keys.contains(&key)));
        let counts = |id: &Id| paragraph || views[id].kind != Kind::Paragraph;
        let focused = self.focused().filter(counts);
        let elements = [focused, self.controls.dialog].into_iter().flatten();
        let elements = elements.chain(read.map(|(id, _)| *id));
        let elements = elements.filter_map(|id| self.tree.bounds(id));
        let menu = self.popup.as_ref().map(|menu| menu.geometry());
        // What is out of view has no size.
        let all = elements.chain(menu);
        all.filter(|r| r.w > 0 && r.h > 0).collect()
    }
    /// `None` too if it would be in the way at both edges. It comes when one of them is free, if its time
    /// is not over by then.
    pub(super) fn lay_strip(&self) -> Option<Laid> {
        let says = self.strip.says()?;
        let (w, h, scale) = self.size;
        let size = self.env.theme.ui_size;
        let pad = u32::from(self.env.theme.spacing);
        let line_height = layout("M", Face::Ui, size, scale).ok()?.height();
        let line_height = line_height.div_ceil(scale.into()).max(1);
        let width = w.saturating_sub(MARK + 2 * pad).max(1) * u32::from(scale);
        let lines = |text: &'static str| -> Option<Vec<&'static str>> {
            let lines = wrap(text, Face::Ui, size, scale, width).ok()?.into_iter();
            Some(lines.map(|line| text[line].trim_end()).collect())
        };
        let (whole, first) = (lines(text(says))?, lines(first(says))?);
        let mut places = Vec::new();
        for lines in [whole, first] {
            let high = (lines.len() as u32 * line_height + pad).min(h);
            for y in [h - high, 0] {
                places.push((Rect::new(0, y as i32, w, high), lines.clone()))
            }
        }
        // A long text can fill the window. The person has to be told all the same.
        let (place, lines) = [true, false].into_iter().find_map(|paragraph| {
            let taken = self.taken(paragraph);
            let free = |place: Rect| !taken.iter().any(|r| crosses(place, *r));
            places.iter().find(|(place, _)| free(*place)).cloned()
        })?;
        Some(Laid {
            place,
            lines,
            line_height,
        })
    }
    pub(crate) fn paint_strip(&mut self, c: &mut Canvas<'_>) -> Result<()> {
        let Some(laid) = self.lay_strip() else {
            return Ok(());
        };
        let (t, r) = (&self.env.theme, laid.place);
        let (pad, scale) = (u32::from(t.spacing), c.scale());
        let edge = if r.y == 0 { r.h as i32 - 1 } else { r.y };
        let fonts = &mut self.fonts;
        let locale = &self.env.locale;
        c.with_clip(r, |c| -> Result<()> {
            c.fill(r, Color::rgb(t.paper));
            c.fill(Rect::new(0, edge, r.w, 1), Color::rgb(t.shadow));
            let x = locale.leading(r.w, MARK, 0) as i32;
            c.fill(Rect::new(x, r.y, MARK, r.h), Color::rgb(t.seal));
            for (i, text) in laid.lines.iter().enumerate() {
                let line = layout(text, Face::Ui, t.ui_size, scale);
                let line = line.map_err(|_| sumi_ui::Error::Text)?;
                let width = line.width().div_ceil(scale.into());
                let x = locale.leading(r.w, width, MARK + pad) as i32;
                let y = r.y + (pad / 2 + i as u32 * laid.line_height) as i32;
                let drawn = fonts.draw(c, (x, y), &line, Color::rgb(t.ink));
                drawn.map_err(|_| sumi_ui::Error::Text)?
            }
            Ok(())
        })
    }
}
fn crosses(a: Rect, b: Rect) -> bool {
    let end = |at: i32, size: u32| i64::from(at) + i64::from(size);
    end(a.x, a.w) > b.x.into()
        && end(b.x, b.w) > a.x.into()
        && end(a.y, a.h) > b.y.into()
        && end(b.y, b.h) > a.y.into()
}
#[cfg(test)]
mod tests;
