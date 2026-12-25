//! Output of any kind, for the tests of the programs that show a terminal: text, every
//! control sequence that the parser knows, with odd numbers, and pieces that make no sense.

pub struct AnyOutput(u64);

const TEXT: [&str; 6] = ["a", "b ", "漢", "e\u{0301}", "\r\n", "\n"];
const SINGLE: [&str; 21] = [
    "\t", "\x08", "\r", "\x0b", "\x0e", "\x0f", "\x1a", "\x18", "\x1b", "\x1b7", "\x1b8", "\x1bD",
    "\x1bE", "\x1bH", "\x1bM", "\x1bZ", "\x1b=", "\x1b>", "\x1b#8", "\x1b(0", "\x1b(B",
];
const STRINGS: [&str; 10] = [
    "\x1b]0;title\x07",
    "\x1b]4;1;rgb:12/34/56\x07",
    "\x1b]8;;http://a\x1b\\",
    "\x1b]10;?\x07",
    "\x1b]11;rgb:1/2/3\x07",
    "\x1b]50;CursorShape=1\x07",
    "\x1b]52;c;YQ==\x07",
    "\x1b]104\x07",
    "\x1bPq#0\x1b\\",
    "\x1b[?2026l",
];
const FINALS: &[u8] = b"@ABCDEFGHIJKLMPSTWXZ`abcdefghklmnpqrstu";
/// Those that move lines come more often.
const LINES: &[u8] = b"JLMMSSTrH";
const BEFORE: [&str; 5] = ["?", ">", "<", "=", ""];
const BETWEEN: [&str; 4] = [" ", "$", "!", ""];
const MODES: [u32; 19] = [
    1, 3, 4, 6, 7, 12, 20, 25, 1000, 1002, 1003, 1004, 1005, 1006, 1007, 1042, 1049, 2004, 2026,
];

impl AnyOutput {
    pub fn new(seed: u64) -> Self {
        Self(seed * 2 + 1)
    }

    /// A number below `n`.
    pub fn any(&mut self, n: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 20) as usize % n
    }

    fn one<T: Copy>(&mut self, of: &[T]) -> T {
        of[self.any(of.len())]
    }

    /// The next piece, for a screen of `rows` rows.
    pub fn next(&mut self, rows: usize) -> String {
        match self.any(16) {
            0..=3 => (0..1 + self.any(12)).map(|_| self.one(&TEXT)).collect(),
            4 => self.one(&SINGLE).into(),
            5 => self.one(&STRINGS).into(),
            6 => {
                let set = self.one(&["h", "l"]);
                format!("\x1b[?{}{set}", self.one(&MODES))
            }
            // Bytes that may begin, end or break a sequence.
            7 => (0..self.any(6))
                .map(|_| char::from(self.one(b"\x1b[]?;0123;mMrS\x07\x9b\\")))
                .collect(),
            8..=11 => {
                let last = char::from(self.one(LINES));
                format!("\x1b[{}{last}", self.numbers(rows))
            }
            _ => {
                let last = char::from(self.one(FINALS));
                let plain = self.any(4) > 0;
                let before = if plain { "" } else { self.one(&BEFORE) };
                let between = if plain { "" } else { self.one(&BETWEEN) };
                format!("\x1b[{before}{}{between}{last}", self.numbers(rows))
            }
        }
    }

    fn numbers(&mut self, rows: usize) -> String {
        let some: Vec<_> = (0..self.any(3))
            .map(|_| match self.any(12) {
                0 => String::new(),
                1 => "0".into(),
                2 => "999".into(),
                3 => "65535".into(),
                4 => "99999999999".into(),
                _ => (1 + self.any(rows + 1)).to_string(),
            })
            .collect();
        some.join(";")
    }
}
