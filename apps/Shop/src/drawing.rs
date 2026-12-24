//! A chart that the app draws itself, and so has to describe itself.
use kami::{Canvas, Color, Drawn, Environment, Rect, prelude::*};
use std::cell::RefCell;
use sumi_gfx::text::{self, Face};

/// What was sold in each week, in euros.
const WEEKS: [u32; 5] = [420, 380, 510, 290, 640];
const MOST: u32 = 640;
const LABEL: &str = "Sold in each week";

pub fn view(env: &Environment) -> View {
    let theme = env.theme;
    let font = RefCell::new(text::Text::default());
    let paint = move |area: Rect, canvas: &mut Canvas<'_>| {
        let scale = canvas.scale();
        let ink = Color::rgb(theme.ink);
        canvas.fill(area, Color::rgb(theme.paper));
        // The room above and below a bar for its texts.
        let line = u32::from(theme.ui_size) + 8;
        let part = area.w / WEEKS.len() as u32;
        let room = area.h.saturating_sub(3 * line);
        let bottom = area.y + area.h as i32 - line as i32;
        for ((label, value, sold), x) in weeks().zip((area.x..).step_by(part.max(1) as usize)) {
            let high = room * sold / MOST;
            let top = bottom - high as i32;
            let bar = Rect::new(x + part as i32 / 4, top, part / 2, high);
            canvas.fill(bar, Color::rgb(theme.title));
            for (text, y) in [(value, top - line as i32), (label, bottom + 4)] {
                // A text that cannot be drawn leaves the bar without it.
                let Ok(text) = text::layout(&text, Face::Ui, theme.ui_size, scale) else {
                    continue;
                };
                let wide = text.width() / u32::from(scale);
                let x = x + part.saturating_sub(wide) as i32 / 2;
                let _ = font.borrow_mut().draw(canvas, (x, y), &text, ink);
            }
        }
        canvas.fill(Rect::new(area.x, bottom, area.w, 1), ink)
    };
    let shows = || {
        let part = |(key, (label, value, _))| Drawn {
            key,
            label,
            value: Some(value),
            ..Drawn::default()
        };
        (1..).zip(weeks()).map(part).collect()
    };
    Column::new((Text::new(LABEL), Drawing::new(LABEL, paint).shows(shows)))
}
/// The texts and the number of each bar. What is drawn and what is told both come from here.
fn weeks() -> impl Iterator<Item = (String, String, u32)> {
    let week = |(n, sold): (u32, u32)| (format!("Week {n}"), format!("€ {sold}"), sold);
    (1..).zip(WEEKS).map(week)
}
