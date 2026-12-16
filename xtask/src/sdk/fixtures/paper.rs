//! Independent destination. Only a round trip through Sketch can
//! produce the second rich selection. The fixture broker checks exit.
use kami::prelude::*;

fn main() -> kami::Result<()> {
    let count = State::new(0u8);
    let status = count.clone();
    App::new("Paper")
        .size(420, 210)
        .window("Paper", move |_| {
            let n = status.get();
            let received = status.clone();
            Column::new((
                Text::new(format!("Verified rich selections: {n}")).padding(24),
                Drawing::new("Sample destination", |_, _| {})
                    .autofocus(true)
                    .on_rich_paste(move |data| {
                        let expected = received.get() + 1;
                        if expected > 2 || data != [0, 255, expected] {
                            return false;
                        }
                        received.set(expected);
                        true
                    })
                    .on_clipboard(
                        move || (n == 1).then(|| (1, "Paper receipt".into())),
                        |_| {},
                    ),
            ))
        })
        .run()?;
    assert_eq!(count.get(), 2);
    Ok(())
}
