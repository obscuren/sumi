//! What another page says of itself, as an assistant would get it.
use kami::prelude::*;

pub fn view(text: &str) -> View {
    // A `Text` is one line.
    let lines: Vec<_> = text.lines().map(Text::new).collect();
    Scroll::new(lines)
        .label("Description")
        // So the keys scroll at once.
        .autofocus(true)
}
