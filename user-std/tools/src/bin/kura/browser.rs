//! Terminal-independent navigation and rendering. Only the job adapter
//! touches raw mode. All bytes supplied to the renderer are untrusted.
use sumi_recovery::{
    Item, Member, hex,
    text::{safe, timestamp},
};
use unicode_width::UnicodeWidthChar;
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Key {
    Up,
    Down,
    PageUp,
    PageDown,
    Home,
    Back,
    Expand,
    Enter,
    Diff,
    Copy,
    Restore,
    Quit,
    Ignore,
}
#[derive(Default)]
struct Decoder(Vec<u8>);
impl Decoder {
    fn byte(&mut self, c: u8) -> Option<Key> {
        use Key::*;
        if self.0.is_empty() && c != 27 {
            return Some(match c.to_ascii_lowercase() {
                b'q' | 3 => Quit,
                b'd' => Diff,
                b'r' => Restore,
                b'c' => Copy,
                b'\n' | b'\r' => Enter,
                8 | 127 => Back,
                _ => Ignore,
            });
        }
        self.0.push(c);
        let k = match self.0.as_slice() {
            b"\x1b" | b"\x1b[" | b"\x1bO" | b"\x1b[5" | b"\x1b[6" | b"\x1b[1" => return None,
            b"\x1b[A" | b"\x1bOA" => Up,
            b"\x1b[B" | b"\x1bOB" => Down,
            b"\x1b[C" | b"\x1bOC" => Expand,
            b"\x1b[D" | b"\x1bOD" => Back,
            b"\x1b[H" | b"\x1bOH" | b"\x1b[1~" => Home,
            b"\x1b[5~" => PageUp,
            b"\x1b[6~" => PageDown,
            _ => Ignore,
        };
        self.0.clear();
        Some(k)
    }
    fn timeout(&mut self) -> Key {
        let lone = self.0 == [27];
        self.0.clear();
        if lone { Key::Back } else { Key::Ignore }
    }
}
fn clip(line: &str, width: usize) -> String {
    let mut out = String::new();
    let mut cols = 0;
    for c in line.chars() {
        let w = c.width().unwrap_or(0);
        if cols + w > width {
            break;
        }
        if w > 0 || cols > 0 {
            out.push(c)
        }
        cols += w;
    }
    out
}
fn size(i: Item) -> String {
    if i.directory {
        "folder".into()
    } else if i.size < 1024 {
        format!("{} B", i.size)
    } else {
        format!("{:.1} KiB", i.size as f64 / 1024.)
    }
}
fn info(m: &Member) -> String {
    format!(
        "#{}  {}  {}  {}",
        m.number,
        timestamp(m.time),
        size(m.item),
        safe(&m.label)
    )
}
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
enum Mode {
    #[default]
    History,
    Folder,
    Preview,
    Diff,
    Actions,
    Confirm,
}
#[derive(Default, Clone)]
struct Pane {
    mode: Mode,
    focus: Option<Item>,
    path: String,
    lines: Vec<String>,
    targets: Vec<(String, Item)>,
    pos: usize,
    scroll: usize,
    next: Option<u64>,
    start: u64,
}
#[derive(Default)]
struct Browser {
    path: String,
    current: Option<Item>,
    rows: Vec<Member>,
    selected: usize,
    inline: Vec<String>,
    pane: Pane,
    stack: Vec<Pane>,
    message: String,
    expanded: bool,
}
impl Browser {
    fn push(&mut self, p: Pane) {
        self.stack.push(std::mem::replace(&mut self.pane, p))
    }
    fn back(&mut self) {
        if let Some(p) = self.stack.pop() {
            self.pane = p;
        }
    }
    fn menu(&mut self, dir: bool) {
        let mut lines = vec![
            "Restore as a copy".to_string(),
            "Restore in place".to_string(),
        ];
        if dir {
            lines.push("Merge and keep conflicts".into())
        }
        lines.push("Cancel".into());
        self.push(Pane {
            mode: Mode::Actions,
            lines,
            ..Pane::default()
        });
    }
    fn confirmation(&mut self, mut lines: Vec<String>) {
        lines.push("Cancel".into());
        lines.push("Confirm restore".into());
        self.push(Pane {
            mode: Mode::Confirm,
            pos: lines.len() - 2,
            lines,
            ..Pane::default()
        });
    }
    fn selected_path(&self) -> (String, Item) {
        let p = &self.pane;
        p.targets.get(p.pos).cloned().unwrap_or_else(|| {
            (
                p.path.clone(),
                p.focus.unwrap_or(self.rows[self.selected].item),
            )
        })
    }
    fn move_by(&mut self, d: isize) {
        if self.pane.mode == Mode::History {
            self.selected = self
                .selected
                .saturating_add_signed(d)
                .min(self.rows.len().saturating_sub(1));
            return;
        }
        let p = &mut self.pane;
        let n = p.lines.len();
        if matches!(p.mode, Mode::Preview | Mode::Diff) && p.targets.is_empty() {
            p.scroll = p.scroll.saturating_add_signed(d).min(n.saturating_sub(1));
        } else {
            let min = if p.mode == Mode::Confirm { n - 2 } else { 0 };
            p.pos = p
                .pos
                .saturating_add_signed(d)
                .min(n.saturating_sub(1))
                .max(min)
        }
    }
    fn frame(&self, cols: usize, rows: usize, colour: bool) -> String {
        let mut out = String::from("\x1b[H\x1b[2J");
        let mut lines = Vec::<(String, &str)>::new();
        if cols < 36 || rows < 10 {
            lines.push(("Resize to 36x10   Q Quit".into(), ""))
        } else {
            let p = &self.pane;
            let header = match p.mode {
                Mode::History => "Restore",
                Mode::Folder => "Saved folder",
                Mode::Preview => "Preview",
                Mode::Diff => "Saved -> Current",
                Mode::Actions => "Restore options",
                Mode::Confirm => "Confirm restore",
            };
            lines.push((format!("Kura  /  {header}"), "1;36"));
            lines.push((
                safe(&sumi_recovery::below(&self.path, &p.path))
                    .trim_end_matches('/')
                    .into(),
                "",
            ));
            let now = self
                .current
                .map(|i| format!("{}   {}", timestamp(Some(i.mtime)), size(i)))
                .unwrap_or_else(|| "Deleted".into());
            if p.mode == Mode::History {
                lines.push((format!("CURRENT    {now}"), ""));
                lines.push(("PREVIOUS VERSIONS".into(), "1"));
                let count = ((rows - 7) / 2).max(1);
                let top = (self.selected + 1).saturating_sub(count);
                if self.rows.is_empty() {
                    lines.push(("No readable versions found".into(), ""))
                }
                for (i, row) in self.rows.iter().enumerate().skip(top).take(count) {
                    let on = i == self.selected;
                    lines.push((
                        format!("{} {}", if on { ">" } else { " " }, info(row)),
                        if on { "7" } else { "" },
                    ))
                }
                if let Some(m) = self.rows.get(self.selected) {
                    lines.push((format!("Preview  {}", hex(m.id)), "36"))
                }
                lines.extend(
                    self.inline
                        .iter()
                        .take(rows.saturating_sub(3 + lines.len()))
                        .map(|line| (line.clone(), "")),
                );
            } else {
                if let Some(m) = self.rows.get(self.selected) {
                    lines.push((info(m), "36"))
                }
                let count = rows.saturating_sub(lines.len() + 3);
                let choose =
                    !p.targets.is_empty() || matches!(p.mode, Mode::Actions | Mode::Confirm);
                let top = if choose {
                    (p.pos + 1).saturating_sub(count)
                } else {
                    p.scroll
                };
                for (i, line) in p.lines.iter().enumerate().skip(top).take(count) {
                    let mark = choose && i == p.pos;
                    let style = if mark {
                        "7"
                    } else if line.starts_with('+') {
                        "32"
                    } else if line.starts_with('-') {
                        "31"
                    } else {
                        ""
                    };
                    lines.push((
                        if choose {
                            format!("{} {line}", if mark { ">" } else { " " })
                        } else {
                            line.clone()
                        },
                        style,
                    ))
                }
            }
            lines.resize(rows - 3, (String::new(), ""));
            lines.push((safe(&self.message), "33"));
            lines.push((
                match p.mode {
                    Mode::History => "Up/Down Select   Right Expand   Enter Open   D Diff",
                    Mode::Actions | Mode::Confirm => "Up/Down Select   Enter Choose   Esc Cancel",
                    _ => "PgUp/PgDn Scroll   Left Back   D Diff",
                }
                .into(),
                "1",
            ));
            lines.push(("C Copy   R Restore   Q Quit".into(), "1"));
        }
        for (i, (line, style)) in lines.iter().take(rows).enumerate() {
            if i > 0 {
                out.push_str("\r\n")
            }
            if colour && !style.is_empty() {
                out.push_str(&format!("\x1b[{style}m"))
            }
            out.push_str(&clip(&safe(line), cols.saturating_sub(1)));
            if colour && !style.is_empty() {
                out.push_str("\x1b[0m")
            }
        }
        out
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    fn grid(b: &Browser, w: usize, h: usize) -> String {
        let mut t = sumi_term::screen::Terminal::new(w, h, 0);
        let frame = b.frame(w, h, true);
        t.feed(frame.as_bytes());
        (0..h)
            .map(|r| (0..w).map(|c| t.cell(r, c).c).collect::<String>())
            .collect::<Vec<_>>()
            .join("\n")
    }
    #[test]
    fn recovery_screens_keep_selection_and_default_to_cancel() {
        let mut b = Browser {
            path: "notes.txt".into(),
            rows: vec![Member {
                number: 183,
                label: "日本語\u{1b}[2J".into(),
                ..Default::default()
            }],
            inline: vec!["Project notes".into()],
            ..Default::default()
        };
        let s = grid(&b, 80, 22);
        assert!(s.contains("Deleted") && s.contains("Project notes") && s.contains("#183"));
        assert!(grid(&b, 30, 7).contains("Resize"));
        b.current = Some(Item::default());
        assert!(grid(&b, 80, 22).contains("CURRENT"));
        b.push(Pane {
            mode: Mode::Diff,
            lines: vec!["-three".into(), "+five".into()],
            ..Default::default()
        });
        assert!(grid(&b, 72, 16).contains("+five"));
        b.back();
        b.push(Pane {
            mode: Mode::Folder,
            lines: vec!["sub/".into()],
            ..Default::default()
        });
        assert!(grid(&b, 60, 14).contains("sub/"));
        b.back();
        b.push(Pane {
            mode: Mode::Preview,
            path: "leaf".into(),
            focus: Some(Item::default()),
            start: 1,
            next: Some(2),
            ..Default::default()
        });
        assert_eq!(b.selected_path().0, "leaf");
        assert_eq!(b.pane.next, Some(b.pane.start + 1));
        assert!(!b.expanded);
        assert!(grid(&b, 80, 20).contains("Preview"));
        b.back();
        b.menu(true);
        assert!(grid(&b, 80, 20).contains("> Restore as a copy"));
        b.confirmation(vec!["overwrite".into()]);
        assert!(grid(&b, 80, 20).contains("> Cancel"));
        b.move_by(1);
        assert!(grid(&b, 80, 20).contains("> Confirm restore"));
        assert_eq!(b.selected, 0);
        assert!(!b.frame(80, 20, false).contains("[32m"));
    }
    #[test]
    fn fragmented_keys() {
        let mut d = Decoder::default();
        for &b in b"\x1b[5" {
            assert!(d.byte(b).is_none())
        }
        assert_eq!(d.byte(b'~'), Some(Key::PageUp));
        assert_eq!(d.byte(27), None);
        assert_eq!(d.timeout(), Key::Back);
        assert_eq!(d.byte(3), Some(Key::Quit));
    }
}
#[cfg(target_os = "sumi")]
mod job {
    use super::*;
    use std::{
        io::{self, IsTerminal, Write},
        os::sumi::terminal::{self, Event, Modes, Ready, Terminal},
        time::Duration,
    };
    use sumi_proto::{BAD_MESSAGE, Status, UNAVAILABLE};
    use sumi_recovery::{
        Recovery, Walk, below,
        guest::{Connection, connect},
    };
    type Api = Recovery<Connection>;
    type R<T> = Result<T, Status>;
    struct Guard(&'static Terminal, Modes);
    impl Drop for Guard {
        fn drop(&mut self) {
            let mut out = io::stdout();
            let _ = out.write_all(b"\x1b[0m\x1b[?25h\x1b[?1049l");
            let _ = out.flush();
            let _ = self.0.set_modes(self.1);
        }
    }
    fn io<T>(r: io::Result<T>) -> R<T> {
        r.map_err(|_| UNAVAILABLE)
    }
    fn folder(api: &mut Api, path: &str) -> R<Pane> {
        let mut p = Pane {
            mode: Mode::Folder,
            path: path.into(),
            ..Pane::default()
        };
        let mut cursor = 0;
        loop {
            let page = api.children(path, false, cursor)?;
            for (name, item) in page.entries {
                if p.targets.len() >= 4096 {
                    return Err(sumi_proto::NO_SPACE);
                }
                p.lines.push(format!(
                    "{}{}  {}",
                    safe(&name),
                    if item.directory { "/" } else { "" },
                    size(item)
                ));
                p.targets.push((below(path, &name), item));
            }
            if page.next == 0 {
                break;
            }
            cursor = page.next;
        }
        if p.lines.is_empty() {
            p.lines.push("(empty folder)".into())
        }
        Ok(p)
    }
    fn history(api: &mut Api, b: &mut Browser) -> R<()> {
        let target = b.rows.get(b.selected).map(|s| s.id);
        loop {
            b.rows = api
                .groups
                .iter()
                .flat_map(|group| {
                    group
                        .iter()
                        .take(if b.expanded { group.len() } else { 1 })
                        .cloned()
                })
                .collect();
            if api.complete || b.rows.len() > b.selected + 1 {
                break;
            }
            api.history()?;
        }
        if let Some(id) = target
            && let Some(i) = b.rows.iter().position(|m| m.id == id)
        {
            b.selected = i
        }
        b.selected = b.selected.min(b.rows.len().saturating_sub(1));
        b.inline.clear();
        b.current = api.live;
        if let Some(row) = b.rows.get(b.selected) {
            api.select(row.id)?;
            if row.item.directory {
                let r = api.children("", false, 0)?;
                b.inline = r
                    .entries
                    .iter()
                    .take(10)
                    .map(|(n, i)| format!("{}  {}", safe(n), size(*i)))
                    .collect();
            } else {
                let data = api.window("", false, row.item, 0, 4096)?;
                b.inline = sumi_recovery::text::preview(&data, 0, row.item.size).lines;
            }
        }
        Ok(())
    }
    fn preview(api: &mut Api, path: &str, item: Item, start: u64) -> R<Pane> {
        let d = api.preview(path, item, start)?;
        let mut lines = vec![format!(
            "{}  {:o}  {}  offset {}",
            size(item),
            item.mode,
            timestamp(Some(item.mtime)),
            start
        )];
        lines.extend(d.lines);
        if !d.complete {
            lines.push("PgDn for more".into())
        }
        Ok(Pane {
            mode: Mode::Preview,
            path: path.into(),
            lines,
            start,
            next: (!d.complete).then_some(d.next),
            focus: Some(item),
            ..Pane::default()
        })
    }
    fn compare(api: &mut Api, path: &str, item: Item) -> R<Pane> {
        let other = api.stat(path, true)?;
        let mut p = Pane {
            mode: Mode::Diff,
            path: path.into(),
            focus: Some(item),
            ..Pane::default()
        };
        if item.directory || other.is_some_and(|x| x.directory) {
            let mut w = Walk::new(path, Some(item), other);
            while w.advance(api)? {}
            p.lines.push("Exact restore effects   /   Merge".into());
            p.targets.push((path.into(), item));
            for e in w.effects.into_iter().skip(1) {
                p.lines.push(format!(
                    "{}   {} / {}",
                    safe(&e.path),
                    e.action(false),
                    e.action(true)
                ));
                p.targets.push((e.path, e.saved.unwrap_or_default()));
            }
        } else {
            p.lines = api.diff(path, item, other)?.lines;
        }
        Ok(p)
    }
    fn update(api: &mut Api, b: &mut Browser, k: Key, rows: usize) -> R<()> {
        use Key::*;
        let mode = b.pane.mode;
        if k == Back {
            b.back();
            return Ok(());
        }
        if b.rows.is_empty() {
            return Ok(());
        }
        let (path, item) = b.selected_path();
        if matches!(mode, Mode::Confirm | Mode::Actions) && k == Enter {
            let i = b.pane.pos;
            if mode == Mode::Confirm || i + 1 == b.pane.lines.len() {
                b.back();
                return Ok(());
            }
            b.confirmation(vec!["Read-only preview. Restore is unavailable.".into()]);
            return Ok(());
        }
        match k {
            Expand if mode == Mode::History => {
                b.expanded = !b.expanded;
                history(api, b)?
            }
            PageDown
                if mode == Mode::Preview
                    && b.pane.scroll + rows.saturating_sub(6) >= b.pane.lines.len()
                    && b.pane.next.is_some() =>
            {
                let start = b.pane.next.unwrap();
                b.pane = preview(api, &path, item, start)?;
            }
            PageUp | Home if mode == Mode::Preview && b.pane.scroll == 0 && b.pane.start > 0 => {
                b.pane = preview(api, &path, item, 0)?;
            }
            Up | Down | PageUp | PageDown | Home => {
                let step = rows.saturating_sub(7).max(1) as isize;
                if mode == Mode::History && k == PageDown {
                    for _ in 0..step {
                        if api.complete {
                            break;
                        }
                        api.history()?;
                    }
                    history(api, b)?;
                }
                b.move_by(match k {
                    Up => -1,
                    Down => 1,
                    PageUp => -step,
                    PageDown => step,
                    Home => isize::MIN,
                    _ => 0,
                });
                if mode == Mode::History {
                    history(api, b)?;
                }
            }
            Enter if mode == Mode::Diff && !b.pane.targets.is_empty() && b.pane.pos > 0 => {
                if let Some(s) = api.stat(&path, false)? {
                    b.push(compare(api, &path, s)?);
                }
            }
            Enter if matches!(mode, Mode::History | Mode::Folder) => {
                if item.directory {
                    b.push(folder(api, &path)?)
                } else {
                    b.push(preview(api, &path, item, 0)?)
                }
            }
            Diff if matches!(mode, Mode::History | Mode::Folder | Mode::Preview) => {
                b.push(compare(api, &path, item)?)
            }
            Restore if !matches!(mode, Mode::Confirm | Mode::Actions) => {
                b.menu(item.directory);
                b.message = "Read only. Restore is not enabled.".into();
            }
            Copy => b.message = "Read only. Restore is not enabled.".into(),
            _ => {}
        }
        Ok(())
    }
    pub fn run(path: String) -> R<()> {
        if !io::stdin().is_terminal() || !io::stdout().is_terminal() {
            return Err(BAD_MESSAGE);
        }
        let tty = terminal::current().ok_or(UNAVAILABLE)?;
        let mut api = connect(&path)?;
        let mut b = Browser {
            path,
            ..Browser::default()
        };
        history(&mut api, &mut b)?;
        let original = io(tty.modes())?;
        io(tty.set_modes(Modes::RAW))?;
        let _guard = Guard(tty, original);
        let mut out = io::stdout();
        io(out.write_all(b"\x1b[?1049h\x1b[?25l"))?;
        let colour = std::env::var_os("NO_COLOR").is_none();
        let mut decoder = Decoder::default();
        let mut size = io(tty.size())?;
        loop {
            let rows = usize::from(size.rows);
            let cols = usize::from(size.cols);
            let frame = b.frame(cols, rows, colour);
            io(out.write_all(frame.as_bytes()))?;
            io(out.flush())?;
            let key = loop {
                let timeout = (!decoder.0.is_empty()).then_some(Duration::from_millis(100));
                match io(tty.wait(timeout))? {
                    Ready::Event => {
                        if let Some(Event::Resized(s)) = tty.next_event() {
                            size = s;
                        }
                        break Key::Ignore;
                    }
                    Ready::TimedOut => break decoder.timeout(),
                    Ready::Input => {
                        let mut byte = [0];
                        if io(tty.read_input(&mut byte))? == 0 {
                            break Key::Quit;
                        }
                        if let Some(k) = decoder.byte(byte[0]) {
                            break k;
                        }
                    }
                }
            };
            if key == Key::Quit {
                break;
            }
            if cols < 36 || rows < 10 || key == Key::Ignore {
                continue;
            }
            b.message.clear();
            if let Err(e) = update(&mut api, &mut b, key, rows) {
                b.message = format!("Unavailable ({e}). Q quits.");
            }
        }
        api.cancel()
    }
}
#[cfg(target_os = "sumi")]
pub use job::run;
