//! [`Bounded`] cuts what a program printed into pieces of [`FEED_CHUNK`] bytes, wherever they
//! end. No letter of a long text may be lost there.

use consoled::history::{Bounded, FEED_CHUNK};
use sumi_term::screen::Terminal;

const COLS: usize = 100;

/// Lines with letters of two bytes, one of a single byte between them, and longer ones.
const TEXTS: [(&str, &str); 3] = [
    ("Russian", "Я и ты: ёж — в лесу, а у нас — чай № 5."),
    (
        "French",
        "L'été, l'élève âgé a déjà payé 5 € à Noël — ça, c'est sûr.",
    ),
    (
        "Greek",
        "Ο ήλιος κι η θάλασσα — ό,τι κι αν πεις, 5 € ο καφές.",
    ),
];

#[test]
fn a_long_text_keeps_every_letter() {
    for (language, line) in TEXTS {
        let lines = 2 * FEED_CHUNK / line.len() + 2;
        // The first piece ends at another byte of the line each time.
        for before in 0..line.len() + 2 {
            let mut text = vec!["x".repeat(before)];
            text.resize(lines, line.to_string());
            let bytes = text.join("\r\n");
            assert!(bytes.len() > 2 * FEED_CHUNK);

            let mut t = Bounded::new(Terminal::new(COLS, lines, 0), usize::MAX);
            t.feed(bytes.as_bytes());
            for (row, expected) in text.iter().enumerate() {
                let shown: String = (0..COLS).map(|c| t.cell(row, c).c).collect();
                assert_eq!(
                    shown.trim_end(),
                    expected,
                    "{language}, row {row}, {before} bytes before"
                );
            }
        }
    }
}
