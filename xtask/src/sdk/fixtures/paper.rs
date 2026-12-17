//! Independent destination. Only a round trip through Sketch can
//! produce the second rich selection. The fixture broker checks exit.
use kami::prelude::*;

fn main() -> kami::Result<()> {
    let count = State::new(0u8);
    let status = count.clone();
    let drops = State::new(0u8);
    let progress = drops.clone();
    let document = State::new(Vec::<String>::new());
    let model = document.clone();
    App::new("Paper")
        .size(600, 360)
        .window("Paper", move |_| {
            let n = status.get();
            let step = progress.get();
            let next = progress.clone();
            let destination = model.clone();
            let contents = model.get().join(" | ");
            let received = status.clone();
            Column::new((
                Text::new(format!("Rich selections: {n}   Drop checks: {step}")).padding(24),
                Text::new(contents),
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
            .on_window_text_drop(move |text, op| {
                use kami::DragOperation::*;
                // Refuse the first move. Retrying must still yield the
                // original bytes, then the source must confirm removal.
                let published = match (step, text, op) {
                    (0, "sample", Copy) | (2, "sample", Move) | (3, "removed", Copy) => true,
                    (1, "sample", Move) => false,
                    _ => panic!("unexpected drop order"),
                };
                let mut lines = destination.get();
                if step == 1 || step == 2 {
                    assert_eq!(lines, ["sample"]);
                }
                if published {
                    lines.push(text.to_owned());
                    destination.set(lines);
                }
                next.set(step + 1);
                published
            })
        })
        .run()?;
    assert_eq!(count.get(), 2);
    assert_eq!(drops.get(), 4);
    assert_eq!(document.get(), ["sample", "sample", "removed"]);
    Ok(())
}
