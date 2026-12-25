//! Where a line can end between two letters that have no space between them.
use unicode_segmentation::UnicodeSegmentation;

/// What is between two letters.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum Gap {
    /// They belong together.
    Closed,
    /// A new word starts, as after a space.
    Word,
    /// A hyphen parts two halves of a word.
    Hyphen,
    /// A sign parts an address or a path. A word with one is taken for that.
    Address,
}
/// What is between the last letter of `before` and `next`. Neither is a space. `before` starts with
/// the line. What stands above cannot count, or a text that grows could not go on from the start of a
/// line.
pub(super) fn gap(before: &str, last: &str, next: &str) -> Gap {
    // Nearly all of most texts.
    if last
        .as_bytes()
        .last()
        .is_some_and(u8::is_ascii_alphanumeric)
    {
        return Gap::Closed;
    }
    let c = next.chars().next().unwrap_or(' ');
    // A sign with a mark on it is another sign.
    match last {
        "-" | "\u{2010}" | "." if c.is_alphanumeric() => {
            let before = &before[..before.len() - last.len()];
            let letter = if before.ends_with(|c: char| c.is_ascii()) {
                &before[before.len() - 1..]
            } else {
                before.graphemes(true).next_back().unwrap_or_default()
            };
            if !letter.starts_with(char::is_alphanumeric) {
                return Gap::Closed;
            }
            let digit = |c: char| c.is_ascii_digit();
            if last == "." {
                // 3.14 is one number.
                return if digit(c) && letter.starts_with(digit) {
                    Gap::Closed
                } else {
                    Gap::Address
                };
            }
            // So is 1e-5.
            let power = before.strip_suffix(['e', 'E']);
            if digit(c) && power.is_some_and(|number| number.ends_with(digit)) {
                Gap::Closed
            } else {
                Gap::Hyphen
            }
        }
        // Of several signs in a row the last one counts, but a hidden file starts with a dot.
        "/" if c == '.' => Gap::Address,
        "/" | "?" | "&" | "=" if c.is_alphanumeric() || matches!(c, '_' | '~' | '%') => {
            Gap::Address
        }
        _ => {
            let last = last.chars().next().unwrap_or(' ');
            let both = is_cjk(last) && is_cjk(c);
            if both && !opens(last) && !closes(c) {
                Gap::Word
            } else {
                Gap::Closed
            }
        }
    }
}
/// The letters and the punctuation of Chinese, Japanese and Korean. The wide forms of other letters
/// and of digits are not among them, as a number should stay in one piece.
fn is_cjk(c: char) -> bool {
    match c as u32 {
        0x1100..=0x11ff // Parts of Korean syllables.
        | 0x2e80..=0x2fdf // Radicals.
        | 0x3001..=0x4dbf // Punctuation, kana, bopomofo, Korean letters, signs, rare characters.
        | 0x4e00..=0x9fff
        | 0xa960..=0xa97f // More parts of syllables.
        | 0xac00..=0xd7ff // Korean syllables.
        | 0xf900..=0xfaff
        | 0xff66..=0xffdc // Narrow kana and Korean letters.
        | 0x1b000..=0x1b16f // Old kana.
        | 0x20000..=0x3fffd // More rare characters.
        => true,
        // Wide and narrow forms.
        0xff01..=0xff65 => opens(c) || closes(c),
        _ => false,
    }
}
/// What does not start a line: closing brackets, what ends a sentence or a part of it, and what goes
/// on from the letter before, such as small kana. Chosen after the classes in "Requirements for
/// Japanese Text Layout" of the W3C, section 3.1.7. Chinese has the same signs.
#[rustfmt::skip]
pub(super) fn closes(c: char) -> bool {
    matches!(c,
        '）' | '］' | '｝' | '｠' | '〉' | '》' | '」' | '』' | '】' | '〕' | '〗' | '〙' | '〛'
        | '〞' | '〟' | '｣'
        | '、' | '。' | '，' | '．' | '：' | '；' | '！' | '？' | '｡' | '､'
        | '・' | '･' | '゠' | '〜' | '～'
        | '々' | '〻' | 'ゝ' | 'ゞ' | 'ヽ' | 'ヾ' | 'ー' | 'ｰ'
        | 'ぁ' | 'ぃ' | 'ぅ' | 'ぇ' | 'ぉ' | 'っ' | 'ゃ' | 'ゅ' | 'ょ' | 'ゎ' | 'ゕ' | 'ゖ'
        | 'ァ' | 'ィ' | 'ゥ' | 'ェ' | 'ォ' | 'ッ' | 'ャ' | 'ュ' | 'ョ' | 'ヮ' | 'ヵ' | 'ヶ'
        | '\u{31f0}'..='\u{31ff}' | 'ｧ'..='ｯ')
}
/// What does not end a line, which is opening brackets. From section 3.1.8 there.
#[rustfmt::skip]
pub(super) fn opens(c: char) -> bool {
    matches!(c,
        '（' | '［' | '｛' | '｟' | '〈' | '《' | '「' | '『' | '【' | '〔' | '〖' | '〘' | '〚'
        | '〝' | '｢')
}
