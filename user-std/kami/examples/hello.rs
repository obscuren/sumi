use kami::prelude::*;

fn main() -> kami::Result<()> {
    App::new("Hello")
        .window("Hello", |_| Text::new("Welcome to Sumi").padding(24))
        .run()
}
