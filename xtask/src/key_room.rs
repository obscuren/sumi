//! How many keys may wait in the keyboard of the guest.
//!
//! QEMU's PS/2 keyboard keeps 16 bytes until the guest reads them. What comes then is gone, and a
//! guest that finds 16 throws all of them away (D3). So never more than 15 may wait, also when the
//! guest stands still for [`STILL`]. The keyboard of the ARM machine has more room.
use std::collections::VecDeque;
use std::time::{Duration, Instant};

/// The most bytes that may wait. With one more the guest has to take it for a loss.
pub const MOST: usize = 15;

/// For how long the guest may stand still. A letter each `TYPE_GAP` just goes through, and only
/// what is longer has to wait. No typed line fits if the guest stands still for longer.
pub const STILL: Duration = Duration::from_millis(300);

/// How long QEMU holds a key if `sendkey` does not say it.
const HOLD: Duration = Duration::from_millis(100);

/// The bytes that `key` (a name of QEMU's, `meta_l`) sends when it is pressed and let go. `None` if
/// it is not known here.
fn bytes_of(key: &str) -> Option<usize> {
    Some(match key {
        "pause" => 6,
        "print" | "sysrq" => 8,
        "ret" | "esc" | "spc" | "tab" | "backspace" | "shift" | "shift_r" | "ctrl" | "alt"
        | "minus" | "equal" | "bracket_left" | "bracket_right" | "backslash" | "semicolon"
        | "apostrophe" | "comma" | "dot" | "slash" | "grave_accent" | "caps_lock" | "num_lock"
        | "scroll_lock" => 2,
        _ if key.len() == 1 => 2,
        _ if key.starts_with('f') && key[1..].parse::<u8>().is_ok() => 2,
        "meta_l" | "meta_r" | "ctrl_r" | "alt_r" | "menu" | "up" | "down" | "left" | "right"
        | "home" | "end" | "pgup" | "pgdn" | "insert" | "delete" | "kp_enter" | "kp_divide" => 4,
        _ => return None,
    })
}

/// The bytes of a chord, `ctrl-alt-f1`. A key that is not known here counts as one with a prefix.
pub fn chord_bytes(chord: &str) -> usize {
    chord.split('-').map(|key| bytes_of(key).unwrap_or(4)).sum()
}

/// The bytes that these keys send in one write, or an error if they are too many.
pub fn batch_bytes(keys: &[&str]) -> Result<usize, String> {
    let bytes = keys.iter().map(|key| chord_bytes(key)).sum();
    if bytes > MOST {
        return Err(format!(
            "{keys:?} are {bytes} bytes in one write, and {MOST} may wait in the keyboard"
        ));
    }
    Ok(bytes)
}

/// The bytes that monitor `commands` (one on each line) send, and how long the keys are held.
fn sends(commands: &str) -> (usize, Duration) {
    let keys = commands.lines().filter_map(|line| {
        let mut words = line.strip_prefix("sendkey ")?.split(' ');
        let bytes = chord_bytes(words.next()?);
        let held = words.next().and_then(|ms| ms.parse().ok());
        Some((bytes, held.map_or(HOLD, Duration::from_millis)))
    });
    keys.fold((0, Duration::ZERO), |(bytes, held), (b, h)| {
        (bytes + b, held + h)
    })
}

/// The keys that can still wait in the guest if it stands still.
#[derive(Default)]
pub struct KeyRoom {
    /// Until when, and how many bytes. The oldest is first.
    waiting: VecDeque<(Instant, usize)>,
}

impl KeyRoom {
    /// When these monitor commands may go, at `now` or later.
    pub fn free_at(&self, commands: &str, now: Instant) -> Instant {
        let (bytes, _) = sends(commands);
        if bytes == 0 {
            return now;
        }
        let waits = |at: Instant| -> usize {
            let left = self.waiting.iter().filter(|(until, _)| *until > at);
            left.map(|(_, bytes)| bytes).sum()
        };
        let later = self.waiting.iter().map(|(until, _)| *until);
        std::iter::once(now)
            .chain(later.filter(|until| *until > now))
            .filter(|at| waits(*at) + bytes <= MOST)
            .min()
            // More than fits alone goes when nothing else waits.
            .or_else(|| self.waiting.iter().map(|(until, _)| *until).max())
            .map_or(now, |at| at.max(now))
    }

    /// These monitor commands went at `now`.
    pub fn sent(&mut self, commands: &str, now: Instant) {
        let (bytes, held) = sends(commands);
        self.waiting.retain(|(until, _)| *until > now);
        if bytes > 0 {
            self.waiting.push_back((now + held + STILL, bytes));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::qemu::{MONITOR_GAP, TYPE_GAP, type_keys};
    use std::{fs, path::Path};

    /// When each command goes, with `gap` between two at least.
    fn times(commands: &[String], gap: Duration) -> Vec<(Duration, String)> {
        let start = Instant::now();
        let (mut room, mut next, mut gone) = (KeyRoom::default(), start, vec![]);
        for command in commands {
            let at = room.free_at(command, next);
            assert!(at >= next);
            room.sent(command, at);
            gone.push((at - start, command.clone()));
            next = at + gap;
        }
        gone
    }
    /// The most bytes that wait if the guest stands still for `STILL`, from any moment on: each
    /// key is pressed when it goes and let go after its time.
    fn most(gone: &[(Duration, String)]) -> usize {
        let mut bytes = vec![];
        for (at, commands) in gone {
            let mut at = *at;
            for command in commands.lines() {
                let (n, held) = sends(command);
                bytes.push((at, n / 2));
                at += held;
                bytes.push((at, n / 2));
            }
        }
        let from = |start: Duration| {
            let waits = bytes
                .iter()
                .filter(|(at, _)| *at >= start && *at < start + STILL);
            waits.map(|(_, n)| n).sum()
        };
        bytes.iter().map(|(at, _)| from(*at)).max().unwrap_or(0)
    }

    #[test]
    fn a_key_is_as_long_as_the_keyboard_says_it() {
        for (chord, bytes) in [
            ("a", 2),
            ("ret", 2),
            ("f12", 2),
            ("shift-a", 4),
            ("ctrl-alt-f1", 6),
            ("up", 4),
            ("delete", 4),
            ("meta_l-spc", 6),
            ("meta_l-left", 8),
        ] {
            assert_eq!(chord_bytes(chord), bytes, "{chord}");
        }
        assert_eq!(sends("sendkey a 20"), (2, Duration::from_millis(20)));
        assert_eq!(sends("sendkey meta_l-v"), (6, HOLD));
        assert_eq!(
            sends("sendkey meta_l-v 1\nsendkey ret 1"),
            (8, Duration::from_millis(2))
        );
        assert_eq!(sends("mouse_move 3 4").0, 0);
    }

    #[test]
    fn no_text_and_no_keys_fill_the_keyboard() {
        let lines = [
            "cp -r one.app applications/ && ./signal 310 210 && ls -l /sys/lib\n",
            "ABC\"|&$(){}<>~XYZ\"\"\"\"",
        ];
        for line in lines {
            let gone = times(&type_keys(line).unwrap(), TYPE_GAP);
            assert!(most(&gone) <= MOST, "{line}: {}", most(&gone));
        }
        for chord in ["meta_l-left", "ctrl-alt-f1", "shift-tab", "down", "a"] {
            let keys = vec![format!("sendkey {chord}"); 20];
            let gone = times(&keys, MONITOR_GAP);
            assert!(most(&gone) <= MOST, "{chord}: {}", most(&gone));
        }
        // A batch between letters.
        let mut keys = type_keys("abcdefg").unwrap();
        keys.push("sendkey meta_l-spc 1\nsendkey s 1\nsendkey i 1".into());
        keys.extend(type_keys("hijklmn").unwrap());
        assert!(most(&times(&keys, TYPE_GAP)) <= MOST);
    }

    /// The boots take as long as before where nothing had to change.
    #[test]
    fn letters_and_clicks_do_not_wait_longer() {
        let gone = times(&type_keys("the quick brown fox").unwrap(), TYPE_GAP);
        assert_eq!(gone.last().unwrap().0, TYPE_GAP * 18);
        let keys = vec!["sendkey ctrl-alt-f1".to_string(); 9];
        assert_eq!(times(&keys, MONITOR_GAP).last().unwrap().0, MONITOR_GAP * 8);
        let now = Instant::now();
        let mut room = KeyRoom::default();
        room.sent(
            "sendkey a 1\nsendkey b 1\nsendkey c 1\nsendkey d 1\nsendkey e 1",
            now,
        );
        assert_eq!(room.free_at("mouse_move 1 1", now), now);
        assert!(room.free_at("sendkey shift-f10", now) == now);
        assert!(room.free_at("sendkey meta_l-v", now) > now);
        // The time counts from when the key is let go.
        let mut room = KeyRoom::default();
        room.sent("sendkey meta_l-left", now);
        assert_eq!(room.free_at("sendkey meta_l-left", now), now + HOLD + STILL);
        // Later all of it is read.
        let later = now + Duration::from_secs(1);
        assert_eq!(room.free_at("sendkey meta_l-v", later), later);
    }

    #[test]
    fn a_batch_has_room_for_fifteen_bytes() {
        assert_eq!(batch_bytes(&["meta_l-spc", "t", "e", "ret"]), Ok(12));
        assert_eq!(batch_bytes(&["a"; 7]), Ok(14));
        assert!(batch_bytes(&["a"; 8]).unwrap_err().contains("16 bytes"));
        assert!(batch_bytes(&["meta_l-v", "ctrl-w", "ctrl-shift-s"]).is_err());
    }

    /// The lists of keys in the source of the checks: `Batch(&["a", "b"])`, and those with a name.
    fn lists(text: &str) -> Vec<Vec<&str>> {
        let mut lists = vec![];
        for (at, start) in ["Batch(&[", "at_once(&[", "keys: &[", "&[&str] = &["]
            .iter()
            .flat_map(|start| text.match_indices(start))
        {
            let list = &text[at + start.len()..];
            let list = &list[..list.find(']').unwrap()];
            let keys: Vec<_> = list
                .split(',')
                .filter_map(|key| key.trim().strip_prefix('"')?.strip_suffix('"'))
                .collect();
            // A list with a name can be one of other words.
            let known = |chord: &&str| chord.split('-').all(|key| bytes_of(key).is_some());
            if start.contains('(') || !keys.is_empty() && keys.iter().all(known) {
                lists.push(keys);
            }
        }
        lists
    }

    /// In every file, so that a new check cannot send too much at once.
    #[test]
    fn no_batch_of_any_check_is_too_long() {
        let mut found = 0;
        let mut dirs = vec![Path::new(env!("CARGO_MANIFEST_DIR")).join("src")];
        while let Some(dir) = dirs.pop() {
            for entry in fs::read_dir(dir).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    dirs.push(path);
                } else if path.extension().is_some_and(|e| e == "rs")
                    && !path.ends_with("key_room.rs")
                {
                    for keys in lists(&fs::read_to_string(&path).unwrap()) {
                        batch_bytes(&keys).unwrap_or_else(|e| {
                            panic!(
                                "{}: {e}. If these are no keys, tell `lists`",
                                path.display()
                            )
                        });
                        found += 1;
                    }
                }
            }
        }
        assert!(found >= 20, "{found} lists");
        let words = r#"const A: &[&str] = &["x", "foo", "bar", "baz", "qux"];"#;
        assert!(lists(words).is_empty());
        let keys = r#"const A: &[&str] = &["meta_l-spc", "e"];"#;
        assert_eq!(lists(keys), [["meta_l-spc", "e"]]);
        assert_eq!(lists("Batch(&[\n \"a\",\n \"b\",\n])"), [["a", "b"]]);
    }
}
