//! What another page says of itself, as an assistant would get it.
use kami::prelude::*;

pub fn view(text: &str) -> View {
    // The margin is inside, so that the bar stays at the side of the window.
    Scroll::new(Paragraph::new(text).padding(6))
        .label("Description")
        // So the keys scroll at once.
        .autofocus(true)
}
