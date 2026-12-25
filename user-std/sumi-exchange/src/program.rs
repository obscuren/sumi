//! Dedicated list and launch connection. Opaque keys are scoped to one
//! connection. Open carries only a key. Terminal may carry one unsubmitted editor line.
use super::{Error, Result};
/// Unsolicited broker-to-launcher notice. It cannot authorize an Open.
pub const INVALIDATED: &[u8] = b"SP02-invalidated";
pub const MAX: usize = 48 * 1024;
pub const COUNT: usize = 256;
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Program {
    pub id: u64,
    pub title: String,
    pub bundle: String,
    pub directory: String,
    pub available: bool,
    pub home: bool,
    pub problem: String,
}
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum SessionAction {
    Lock,
    Logout,
    Restart,
    Shutdown,
}
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Message {
    Session(u64, SessionAction),
    Scan(u64),
    Terminal(u64, Option<String>),
    /// Launch the session's fixed terminal shortcut. No command data on the wire.
    Shortcut(u64),
    Open(u64, u64),
    List(u64, Vec<Program>),
}
fn read<const N: usize>(b: &mut &[u8]) -> Result<[u8; N]> {
    b.split_off(..N)
        .ok_or(Error::Invalid)?
        .try_into()
        .map_err(|_| Error::Invalid)
}
fn number(b: &mut &[u8]) -> Result<u64> {
    Ok(u64::from_le_bytes(read(b)?))
}
fn string(b: &mut &[u8]) -> Result<String> {
    let [n] = read(b)?;
    let s = std::str::from_utf8(b.split_off(..n as usize).ok_or(Error::Invalid)?)
        .map_err(|_| Error::Invalid)?;
    Ok(s.into())
}
/// Restrict drafts to visible characters on the current keyboard layout.
/// Never allow line terminators, invisible formatting or terminal escapes.
pub fn valid_draft(line: &str) -> bool {
    !line.trim().is_empty() && line.len() <= 128 && line.bytes().all(|b| (0x20..=0x7e).contains(&b))
}
impl Program {
    // Book allocates nonzero low words. Zero reserves a display-only
    // slot, outside both the Open and installation preference domains.
    pub fn is_command(&self) -> bool {
        self.id as u32 == 0
    }

    pub fn command(slot: u32, directory: &str, name: &str) -> Option<Self> {
        let row = Self {
            id: u64::from(slot) << 32,
            title: name.into(),
            directory: directory.into(),
            available: true,
            home: false,
            bundle: String::new(),
            problem: String::new(),
        };
        row.draft()?;
        Some(row)
    }

    pub fn draft(&self) -> Option<String> {
        if !self.is_command()
            || self.id == 0
            || !self.available
            || self.home
            || !self.bundle.is_empty()
            || !self.problem.is_empty()
            || !matches!(
                self.directory.as_str(),
                "/bin" | "/usr/local/bin" | "/usr/bin"
            )
            || self.title.is_empty()
            || self.title.starts_with('.')
            || !self
                .title
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"-_.+".contains(&b))
        {
            return None;
        }
        let line = format!("{}/{}", self.directory, self.title);
        valid_draft(&line).then_some(line)
    }

    /// SP02 retains the full 64-bit key for Open. Only the broker assigns
    /// these connection-local numbers. The high word identifies a verified
    /// installation for display preferences only. Zero means no continuity.
    pub fn key(serial: u32, favourite: Option<u32>) -> u64 {
        u64::from(favourite.unwrap_or_default()) << 32 | u64::from(serial)
    }

    pub fn favourite(&self) -> Option<u32> {
        let tag = (self.id >> 32) as u32;
        (!self.is_command() && self.available && tag != 0).then_some(tag)
    }

    /// A bounded list ends in this diagnostic when additional rows were omitted.
    pub const OVERFLOW: &'static str = "Catalogue full. Remove unused bundles and refresh";

    pub fn truncated(items: &[Self]) -> bool {
        items.last().is_some_and(|p| p.problem == Self::OVERFLOW)
    }

    fn append(&self, b: &mut Vec<u8>) -> Result<()> {
        let p = self;
        if p.is_command() {
            p.draft().ok_or(Error::Invalid)?;
        } else if p.id == 0
            || p.title.is_empty()
            || (p.bundle.is_empty() && p.problem.is_empty())
            || (p.available && !p.problem.is_empty())
            || !p.directory.ends_with(".app")
            || p.directory.contains(['/', '\\'])
        {
            return Err(Error::Invalid);
        }
        b.extend(p.id.to_le_bytes());
        b.push(p.available as u8);
        b.push(p.home as u8);
        for s in [&p.title, &p.bundle, &p.directory, &p.problem] {
            if s.len() > 255
                || s.chars().any(|c| {
                    c.is_control() || matches!(c,'\u{202a}'..='\u{202e}'|'\u{2066}'..='\u{2069}')
                })
            {
                return Err(Error::Invalid);
            }
            b.push(s.len() as u8);
            b.extend(s.as_bytes());
        }

        Ok(())
    }
    /// Preserve the prefix of a catalogue which fits one reply. Applications
    /// precede diagnostics. An overflow consumes the last row as a warning
    /// about the first omitted entry, with no executable choice attached.
    pub fn bounded_list(mut items: Vec<Self>) -> Result<(Vec<Self>, usize)> {
        let mut b = Message::List(1, vec![]).encode()?;
        let mut offsets = Vec::new();
        for p in &items {
            offsets.push(b.len());
            p.append(&mut b)?;
            if offsets.len() > COUNT || b.len() > MAX {
                // Optional PATH hints follow the complete bundle list.
                // Never displace a bundle or diagnostic to fit a hint.
                if p.is_command() {
                    let retained = offsets.len() - 1;
                    items.truncate(retained);
                    return Ok((items, retained));
                }
                for (i, &offset) in offsets.iter().enumerate().rev() {
                    if i >= COUNT {
                        continue;
                    }
                    b.truncate(offset);
                    let row = &mut items[i];
                    row.problem = Self::OVERFLOW.into();
                    row.available = false;
                    row.append(&mut b)?;
                    if b.len() <= MAX {
                        items.truncate(i + 1);
                        return Ok((items, i));
                    }
                }
                return Err(Error::TooLarge);
            }
        }
        let count = items.len();
        Ok((items, count))
    }
}
impl Message {
    pub fn serial(&self) -> u64 {
        match self {
            Self::Session(n, _)
            | Self::Terminal(n, _)
            | Self::Shortcut(n)
            | Self::Scan(n)
            | Self::Open(n, _)
            | Self::List(n, _) => *n,
        }
    }
    pub fn encode(&self) -> Result<Vec<u8>> {
        if self.serial() == 0 {
            return Err(Error::Invalid);
        }
        let mut b = b"SP02".to_vec();
        b.extend(self.serial().to_le_bytes());
        match self {
            Self::Session(_, kind) => b.push(match kind {
                SessionAction::Lock => 7,
                SessionAction::Logout => 8,
                SessionAction::Restart => 9,
                SessionAction::Shutdown => 10,
            }),
            Self::Scan(_) => b.push(1),
            Self::Shortcut(_) => b.push(6),
            Self::Terminal(_, None) => b.push(4),
            Self::Terminal(_, Some(line)) if valid_draft(line) => {
                b.push(5);
                b.push(line.len() as u8);
                b.extend(line.as_bytes());
            }
            Self::Open(_, id) if *id as u32 != 0 => {
                b.push(2);
                b.extend(id.to_le_bytes());
            }
            Self::List(_, items) if items.len() <= COUNT => {
                b.push(3);
                b.extend((items.len() as u16).to_le_bytes());
                let mut keys = std::collections::BTreeSet::new();
                for p in items {
                    if !keys.insert(p.id) {
                        return Err(Error::Invalid);
                    }
                    p.append(&mut b)?;
                    if b.len() > MAX {
                        return Err(Error::TooLarge);
                    }
                }
            }
            _ => return Err(Error::Invalid),
        }
        Ok(b)
    }
    pub fn decode(mut b: &[u8]) -> Result<Self> {
        if b.len() > MAX || read::<4>(&mut b)? != *b"SP02" {
            return Err(Error::Invalid);
        }
        let serial = number(&mut b)?;
        let result = match read(&mut b)? {
            [7] => Self::Session(serial, SessionAction::Lock),
            [8] => Self::Session(serial, SessionAction::Logout),
            [9] => Self::Session(serial, SessionAction::Restart),
            [10] => Self::Session(serial, SessionAction::Shutdown),
            [1] => Self::Scan(serial),
            [6] => Self::Shortcut(serial),
            [4] => Self::Terminal(serial, None),
            [5] => Self::Terminal(serial, Some(string(&mut b)?)),
            [2] => Self::Open(serial, number(&mut b)?),
            [3] => {
                let count = u16::from_le_bytes(read(&mut b)?) as usize;
                if count > COUNT {
                    return Err(Error::TooLarge);
                }
                let mut rows = Vec::with_capacity(count);
                for _ in 0..count {
                    rows.push(Program {
                        id: number(&mut b)?,
                        available: match read(&mut b)? {
                            [0] => false,
                            [1] => true,
                            _ => return Err(Error::Invalid),
                        },
                        home: match read(&mut b)? {
                            [0] => false,
                            [1] => true,
                            _ => return Err(Error::Invalid),
                        },
                        title: string(&mut b)?,
                        bundle: string(&mut b)?,
                        directory: string(&mut b)?,
                        problem: string(&mut b)?,
                    });
                }
                Self::List(serial, rows)
            }
            _ => return Err(Error::Invalid),
        };
        if !b.is_empty() {
            return Err(Error::Invalid);
        }
        result.encode()?;
        Ok(result)
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    fn item() -> Program {
        Program {
            id: 1,
            title: "Text".into(),
            bundle: "org.text".into(),
            directory: "Text.app".into(),
            available: true,
            home: false,
            problem: String::new(),
        }
    }
    #[test]
    fn overflow_survives_the_wire_and_only_flags_incomplete_lists() {
        let items: Vec<_> = (1..=COUNT + 1)
            .map(|id| Program {
                id: id as u64,
                ..item()
            })
            .collect();
        assert!(!Program::truncated(
            &Program::bounded_list(items[..COUNT].to_vec()).unwrap().0
        ));
        let (rows, retained) = Program::bounded_list(items).unwrap();
        assert_eq!(retained, COUNT - 1);
        let wire = Message::List(1, rows).encode().unwrap();
        let Message::List(_, rows) = Message::decode(&wire).unwrap() else {
            panic!()
        };
        assert!(Program::truncated(&rows));
    }

    #[test]
    fn diagnostics_require_an_unavailable_installation_and_valid_origin() {
        let mut row = item();
        row.home = true;
        row.problem = "Missing executable".into();
        assert!(Message::List(1, vec![row.clone()]).encode().is_err());
        row.available = false;
        row.bundle.clear();
        let frame = Message::List(1, vec![row]);
        let mut bytes = frame.encode().unwrap();
        assert_eq!(Message::decode(&bytes), Ok(frame));
        bytes[24] = 2;
        assert!(Message::decode(&bytes).is_err());
    }
    #[test]
    fn request_and_list_reject_truncation_surplus_and_ambiguous_ids() {
        for frame in [
            Message::Scan(1),
            Message::Session(2, SessionAction::Lock),
            Message::Session(2, SessionAction::Logout),
            Message::Session(2, SessionAction::Restart),
            Message::Session(2, SessionAction::Shutdown),
            Message::Terminal(2, None),
            Message::Shortcut(6),
            Message::Terminal(3, Some("echo hi > output".into())),
            Message::Open(2, 1),
            Message::List(3, vec![item()]),
        ] {
            let mut b = frame.encode().unwrap();
            assert_eq!(Message::decode(&b).unwrap(), frame);
            for n in 0..b.len() {
                assert!(Message::decode(&b[..n]).is_err());
            }
            b.push(0);
            assert!(Message::decode(&b).is_err());
        }
        for bad in [
            "",
            "  ",
            "ls\n",
            "a\r",
            "\x1b[A",
            "a\u{202e}",
            &"a".repeat(129),
        ] {
            assert!(Message::Terminal(1, Some(bad.into())).encode().is_err());
        }
        assert!(Message::Scan(0).encode().is_err());
        assert!(Message::Open(1, 0).encode().is_err());
        assert!(Message::List(1, vec![item(), item()]).encode().is_err());
        let mut bad = item();
        bad.title = "fake\nwindow".into();
        assert!(Message::List(1, vec![bad]).encode().is_err());
    }
}

/// A child may request one ordinary launch with a consumed Open gesture.
/// The one transferred endpoint is reserved for the asynchronous result.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ApplicationOpen {
    pub epoch: u64,
    pub serial: u64,
    pub directory: String,
}
impl ApplicationOpen {
    pub const PREFIX: &'static [u8; 4] = b"SO01";
    pub fn encode(&self) -> Result<Vec<u8>> {
        use sumi_proto::app::{
            Intent,
            control::{Open, SIZE},
        };
        if self.epoch == 0 {
            return Err(Error::Invalid);
        }
        let mut bytes = vec![0; 12 + SIZE];
        bytes[..4].copy_from_slice(Self::PREFIX);
        bytes[4..12].copy_from_slice(&self.epoch.to_le_bytes());
        let n = Open {
            serial: self.serial,
            directory: &self.directory,
            target: 0,
            intent: Intent::Launch,
        }
        .encode(&mut bytes[12..])
        .map_err(|_| Error::Invalid)?;
        bytes.truncate(12 + n);
        Ok(bytes)
    }
    pub fn decode(bytes: &[u8]) -> Result<Self> {
        use sumi_proto::app::{Intent, control::Open};
        let mut body = bytes.strip_prefix(Self::PREFIX).ok_or(Error::Invalid)?;
        let epoch = u64::from_le_bytes(read(&mut body)?);
        // The handle for the answer belongs to the message around it.
        let q = Open::decode(body, 0).map_err(|_| Error::Invalid)?;
        if epoch == 0 || q.target != 0 || q.intent != Intent::Launch {
            return Err(Error::Invalid);
        }
        Ok(Self {
            epoch,
            serial: q.serial,
            directory: q.directory.to_owned(),
        })
    }
}
#[cfg(test)]
#[test]
fn application_open_has_no_target_commands_or_issuer_operations() {
    use sumi_proto::app::{
        Intent,
        control::{Open, SIZE},
    };
    let q = ApplicationOpen {
        epoch: 3,
        serial: 4,
        directory: "Notes.app".into(),
    };
    let raw = q.encode().unwrap();
    assert_eq!(ApplicationOpen::decode(&raw), Ok(q));
    for n in 0..raw.len() {
        assert!(ApplicationOpen::decode(&raw[..n]).is_err());
    }
    for (intent, target) in [
        (Intent::Quit, 0),
        (Intent::Login, 0),
        (Intent::Launch, 7),
        (Intent::Reopen, 0),
    ] {
        let mut bad = raw[..12].to_vec();
        bad.resize(12 + SIZE, 0);
        let n = Open {
            intent,
            target,
            serial: 4,
            directory: "Notes.app",
        }
        .encode(&mut bad[12..])
        .unwrap();
        assert!(ApplicationOpen::decode(&bad[..12 + n]).is_err());
    }
}

#[test]
fn commands_are_never_installation_keys_or_shell_syntax() {
    for name in [
        "",
        "..",
        "a/b",
        "echo x",
        "echo;id",
        "$(id)",
        "a\nb",
        &"x".repeat(124),
    ] {
        assert!(Program::command(1, "/bin", name).is_none());
    }
    assert!(Program::command(1, "/tmp", "demo").is_none());
    let mut row = Program::command(1, "/usr/local/bin", "c++").unwrap();
    assert_eq!(row.favourite(), None);
    assert!(Message::Open(1, row.id).encode().is_err());
    let frame = Message::List(1, vec![row.clone()]);
    assert_eq!(Message::decode(&frame.encode().unwrap()), Ok(frame));
    row.bundle = "org.fake".into();
    assert!(Message::List(1, vec![row]).encode().is_err());
}

#[test]
fn command_hints_never_displace_catalogue_rows() {
    for length in [5, 240] {
        let mut rows = Vec::new();
        for id in 1..=COUNT {
            let item = Program {
                id: id as u64,
                title: "a".repeat(length),
                bundle: "org.test".into(),
                directory: "Test.app".into(),
                available: true,
                home: false,
                problem: String::new(),
            };
            rows.push(item);
            if Message::List(1, rows.clone()).encode().is_err() {
                rows.pop();
                break;
            }
        }
        let expected = rows.clone();
        let count = rows.len();
        for id in 1..=16 {
            rows.push(Program::command(id, "/bin", &"x".repeat(120)).unwrap());
        }
        let (actual, retained) = Program::bounded_list(rows).unwrap();
        assert_eq!(&actual[..count], &expected);
        assert!(retained < count + 16);
        assert!(Message::List(1, actual).encode().is_ok());
    }
}

#[test]
fn menu_roundtrip_and_bounds() {
    for msg in [
        Menu::Pins(1, vec!["Sumi Edit".into()]),
        Menu::Choose(1, 0, false),
        Menu::Tray(160),
        Menu::Shown(true),
        Menu::Shown(false),
    ] {
        let bytes = msg.encode().unwrap();
        assert_eq!(Menu::decode(&bytes), Ok(msg));
        assert!(Menu::decode(&bytes[..bytes.len() - 1]).is_err());
    }
    assert!(
        Menu::Pins(1, vec!["a".repeat(255); COUNT])
            .encode()
            .is_err()
    );
    assert!(Menu::decode(&vec![0; MAX + 1]).is_err());
    assert!(Menu::Tray(161).encode().is_err());
    assert!(Menu::Pins(0, vec!["Bad".into()]).encode().is_err());
    assert!(
        Menu::Pins(1, vec!["Bad".into(); COUNT + 1])
            .encode()
            .is_err()
    );
}

/// Dedicated unsolicited messages. Labels are presentation only. The
/// launcher resolves each selection against its own current pin revision.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Menu {
    Pins(u64, Vec<String>),
    Choose(u64, u16, bool),
    Tray(u32),
    /// Whether the launcher is open. It says so first once it has Super+Space, and then at each change.
    Shown(bool),
}

impl Menu {
    pub fn encode(&self) -> Result<Vec<u8>> {
        let mut b = b"SM01".to_vec();
        match self {
            Self::Pins(rev, names) if names.len() <= COUNT && (*rev != 0 || names.is_empty()) => {
                b.push(1);
                b.extend(rev.to_le_bytes());
                for s in names {
                    if s.trim().is_empty() || s.chars().any(char::is_control) {
                        return Err(Error::Invalid);
                    }
                    b.push(s.len().try_into().map_err(|_| Error::Invalid)?);
                    b.extend(s.as_bytes());
                }
            }
            Self::Choose(rev, index, remove) if *rev != 0 && usize::from(*index) < COUNT => {
                b.push(2);
                b.extend(rev.to_le_bytes());
                b.extend(index.to_le_bytes());
                b.push(u8::from(*remove));
            }
            Self::Shown(open) => b.extend([3, u8::from(*open)]),
            Self::Tray(width) if *width <= 160 => {
                b.push(4);
                b.extend(width.to_le_bytes());
            }
            _ => return Err(Error::Invalid),
        }
        if b.len() > MAX {
            return Err(Error::Invalid);
        }
        Ok(b)
    }
    pub fn decode(packet: &[u8]) -> Result<Self> {
        if packet.len() > MAX {
            return Err(Error::Invalid);
        }
        let mut b = packet.strip_prefix(b"SM01").ok_or(Error::Invalid)?;
        let msg = match read(&mut b)? {
            [1] => {
                let rev = number(&mut b)?;
                let mut names = Vec::new();
                while !b.is_empty() {
                    if names.len() == COUNT {
                        return Err(Error::Invalid);
                    }
                    names.push(string(&mut b)?);
                }
                Self::Pins(rev, names)
            }
            [2] => Self::Choose(
                number(&mut b)?,
                u16::from_le_bytes(read(&mut b)?),
                read(&mut b)? == [1],
            ),
            [3] => Self::Shown(read(&mut b)? == [1]),
            [4] => Self::Tray(u32::from_le_bytes(read(&mut b)?)),
            _ => return Err(Error::Invalid),
        };
        if msg.encode()? != packet {
            return Err(Error::Invalid);
        }
        Ok(msg)
    }
}
