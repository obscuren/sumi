//! What another page says of itself, as an assistant would get it.
use kami::prelude::*;

pub fn view(text: &str) -> View {
    Scroll::new(Paragraph::new(text))
        .label("Description")
        // So the keys scroll at once.
        .autofocus(true)
}
