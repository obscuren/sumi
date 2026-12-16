use crate::editor::{Buffer, Motion, Tabs, ViewId, syntax::Language};
use kami::{
    Command, DocumentApp,
    document::{Close, Decision, DocumentId, Model, Progress, Ticket, View},
};
use sumi::document::{
    Error, Result,
    selected::{File, Files, Selected},
};
use sumi_proto::{dir::publish::LIMIT, screen::mods};

pub const VIEW: ViewId = ViewId(1);
const MAX_TABS: usize = 8;
impl Model for Buffer {
    fn load(bytes: &[u8]) -> Result<Self> {
        Ok(Self::new(
            std::str::from_utf8(bytes)
                .map_err(|_| Error::Invalid)?
                .into(),
        )
        .with_limit(LIMIT))
    }
    fn bytes(&self) -> &[u8] {
        self.text().as_bytes()
    }
    fn dirty(&self) -> bool {
        self.dirty()
    }
    fn saved(&mut self) {
        self.mark_saved(self.revision());
    }
}

#[derive(Default, Debug, PartialEq, Eq, Clone, Copy)]
pub enum Panel {
    #[default]
    None,
    Find,
    Open,
    Save(bool),
    Confirm(Ticket),
}

#[derive(Default)]
pub struct Workspace {
    pub docs: DocumentApp<Buffer, File>,
    pub tabs: Tabs<DocumentId>,
    pub panel: Panel,
    pub status: String,
    pub files: Vec<String>,
    pub page: usize,
    pub numbers: bool,
    pub highlight: bool,
    provider: Files,
    initial: Option<View>,
    clipboard: String,
}

impl Workspace {
    pub fn start() -> Self {
        let mut w = Self {
            numbers: true,
            highlight: true,
            ..Default::default()
        };
        let v = w.docs.launch(1).expect("empty text");
        w.tabs.open(v.document);
        w.initial = Some(v);
        w
    }
    pub fn active(&self) -> DocumentId {
        *self.tabs.active().unwrap()
    }
    pub fn buffer(&self) -> &Buffer {
        self.docs.model(self.active()).unwrap()
    }
    fn edit(&mut self) -> Result<&mut Buffer> {
        self.docs.model_mut(self.active())
    }
    pub fn title(&self, id: DocumentId) -> &str {
        self.docs.file(id).map_or("Untitled", |d| d.name())
    }
    pub fn language(&self) -> Language {
        if !self.highlight {
            return Language::Plain;
        }
        match self
            .title(self.active())
            .rsplit_once('.')
            .map(|(_, ext)| ext)
        {
            Some("rs") => Language::Rust,
            Some("c" | "h") => Language::C,
            _ => Language::Plain,
        }
    }
    pub fn report(&mut self, error: Error) {
        self.status = match error {
            Error::TooLarge => "Edit exceeds the 96 KiB save limit",
            Error::Conflict => "File exists or changed. Choose a new name.",
            Error::Invalid => "Expected a valid filename or UTF-8 text",
            Error::Denied => "Access denied",
            Error::Uncertain => "Save incomplete or uncertain. Check the destination.",
            Error::Busy => "Finish the current operation first",
            _ => "Operation failed",
        }
        .into();
    }
    pub fn switch(&mut self, id: DocumentId) -> Result<()> {
        self.docs.show(View {
            window: 1,
            document: id,
        })?;
        self.tabs.open(id);
        self.panel = Panel::None;
        self.status.clear();
        Ok(())
    }
    pub fn reorder(&mut self, right: bool) {
        let key = self.active();
        let index = self.tabs.keys().iter().position(|k| *k == key).unwrap();
        self.tabs.reorder(
            &key,
            if right {
                index + 1
            } else {
                index.saturating_sub(1)
            },
        );
    }
    pub fn open(&mut self, name: &str) -> Result<()> {
        if self.tabs.keys().len() >= MAX_TABS {
            return Err(Error::Busy);
        }
        let view = self.docs.open(1, &mut self.provider, Files::file(name)?)?;
        self.switch(view.document)
    }
    /// Open only after the broker's transfer is verified. Keep the starter
    /// tab intact until the incoming model has loaded successfully.
    pub fn selected(&mut self, selected: Selected) -> Result<()> {
        if matches!(self.panel, Panel::Confirm(_) | Panel::Save(_)) {
            return Err(Error::Busy);
        }
        if self.tabs.keys().len() >= MAX_TABS
            && !self.tabs.keys().iter().any(|&id| {
                self.docs
                    .file(id)
                    .is_some_and(|doc| doc.identity() == selected.identity())
            })
        {
            return Err(Error::Busy);
        }
        let starter = self.initial.filter(|v| {
            self.tabs.keys() == [v.document]
                && self.docs.file(v.document).is_none()
                && self.buffer().text().is_empty()
                && !self.buffer().dirty()
                && !self.buffer().can_redo()
        });
        let target = self
            .docs
            .open(1, &mut self.provider, File::Selected(selected))?;
        self.initial = None;
        if let Some(view) = starter {
            let Progress::Ready(ticket) = self.docs.begin(Close::Tab(view))? else {
                unreachable!("starter is clean")
            };
            self.docs.commit(ticket)?;
            self.tabs.detach(&view.document);
        }
        self.switch(target.document)?;
        if self.needs_destination() {
            self.status = "Read-only source. Save creates a private copy.".into();
        }
        Ok(())
    }
    fn needs_destination(&self) -> bool {
        self.docs
            .file(self.active())
            .is_none_or(|file| file.is_selected())
    }
    pub fn save_copy(&mut self, name: &str) -> Result<()> {
        let Panel::Save(close) = self.panel else {
            return Err(Error::Stale);
        };
        self.provider.choose(name)?;
        self.docs.save_as(self.active(), &mut self.provider)?;
        self.panel = Panel::None;
        self.status = "Saved in app storage".into();
        if close {
            self.close()?;
        }
        Ok(())
    }
    pub fn can_close(&mut self) -> bool {
        if matches!(self.panel, Panel::Confirm(_)) {
            return false;
        }
        if let Some(id) = self
            .tabs
            .keys()
            .iter()
            .copied()
            .find(|&id| self.docs.model(id).unwrap().dirty())
        {
            let _ = self.switch(id);
            let _ = self.close();
            return false;
        }
        true
    }
    fn close(&mut self) -> Result<()> {
        let progress = self.docs.begin(Close::Tab(View {
            window: 1,
            document: self.active(),
        }))?;
        self.finish(progress)
    }
    fn finish(&mut self, p: Progress) -> Result<()> {
        self.panel = Panel::None;
        match p {
            Progress::Cancelled => (),
            Progress::Prompt(ticket, _) => self.panel = Panel::Confirm(ticket),
            Progress::Ready(t) => {
                self.docs.commit(t)?;
                self.tabs.detach(&self.active());
                let id = match self.tabs.active() {
                    Some(id) => *id,
                    None => self.docs.untitled(1)?.document,
                };
                self.switch(id)?;
            }
        }
        Ok(())
    }
    pub fn answer(&mut self, choice: Decision) -> Result<()> {
        let Panel::Confirm(t) = self.panel else {
            return Err(Error::Stale);
        };
        // An untitled or selected document needs the filename panel before publication.
        let pick = choice == Decision::Save && self.needs_destination();
        let action = if pick { Decision::Cancel } else { choice };
        self.panel = Panel::None;
        let p = self.docs.decide(t, action, &mut self.provider)?;
        self.finish(p)?;
        if pick {
            self.panel = Panel::Save(true);
        }
        Ok(())
    }
    pub fn find(&mut self, term: &str, replacement: Option<&str>) -> Result<()> {
        if term.is_empty() {
            self.status = "Enter text to find".into();
        } else if let Some(value) = replacement {
            let n = self
                .edit()?
                .replace_all(VIEW, term, value)
                .ok_or(Error::TooLarge)?;
            self.status = format!("{n} replacements");
        } else if !self.edit()?.find(VIEW, term) {
            self.status = "No match".into();
        } else {
            self.status.clear();
        }
        Ok(())
    }
    pub fn enabled(&self, c: &Command) -> bool {
        if self.buffer().read_only()
            && matches!(
                c,
                Command::Save | Command::SaveAs | Command::Cut | Command::Paste
            )
        {
            return false;
        }
        if matches!(self.panel, Panel::Confirm(_)) {
            return false;
        }
        match c {
            Command::New => self.tabs.keys().len() < MAX_TABS,
            Command::Cut | Command::Copy => !self.buffer().selected(VIEW).is_empty(),
            Command::Paste => !self.clipboard.is_empty(),
            Command::Undo => self.buffer().can_undo(),
            Command::Redo => self.buffer().can_redo(),
            _ => true,
        }
    }
    pub fn command(&mut self, c: &Command) -> Result<()> {
        if !self.enabled(c) {
            return Err(Error::Busy);
        }
        self.status.clear();
        match c {
            Command::New => {
                let v = self.docs.untitled(1)?;
                self.switch(v.document)?;
            }
            Command::Open => {
                self.files = self.provider.list()?;
                self.page = 0;
                self.panel = Panel::Open;
            }
            Command::Save if !self.needs_destination() => {
                self.docs.save(self.active(), &mut self.provider)?;
                self.status = "Saved".into();
            }
            Command::Save | Command::SaveAs => self.panel = Panel::Save(false),
            Command::Find => self.panel = Panel::Find,
            Command::Close => self.close()?,
            Command::Undo => {
                self.edit()?.undo(VIEW);
            }
            Command::Redo => {
                self.edit()?.redo(VIEW);
            }
            Command::SelectAll => self.edit()?.select_all(VIEW),
            Command::Cut | Command::Copy => {
                self.clipboard = self.buffer().selected(VIEW).into();
                if *c == Command::Cut {
                    self.edit()?.delete(VIEW, false);
                }
            }
            Command::Paste => {
                let bytes = self.clipboard.clone();
                self.input(&bytes);
            }
            _ => return Err(Error::Invalid),
        }
        Ok(())
    }
    pub fn input(&mut self, text: &str) -> bool {
        if !text
            .chars()
            .any(|c| c.is_control() && !matches!(c, '\r' | '\n' | '\t'))
            && let Ok(b) = self.edit()
        {
            if (b.text().len() - b.selected(VIEW).len()).saturating_add(text.len()) > LIMIT {
                self.report(Error::TooLarge);
            } else {
                let accepted = b.insert(VIEW, text);
                self.status.clear();
                return accepted;
            }
        }
        false
    }
    pub fn point(&mut self, row: usize, col: usize) {
        if let Ok(b) = self.edit() {
            let pos = b.offset(row, col).unwrap_or(b.text().len());
            b.select(VIEW, pos, pos);
        }
    }
    pub fn key(&mut self, key: u16, m: u16) -> bool {
        use Motion::*;
        let control = m & mods::CTRL != 0;
        if control && matches!(key, 0x4b | 0x4e) && !matches!(self.panel, Panel::Confirm(_)) {
            let right = key == 0x4e;
            if m & mods::SHIFT != 0 {
                self.reorder(right);
            } else {
                let keys = self.tabs.keys();
                let index = keys.iter().position(|&id| id == self.active()).unwrap();
                let next = if right {
                    index + 1
                } else {
                    index + keys.len() - 1
                };
                let _ = self.switch(keys[next % keys.len()]);
            }
            return true;
        }
        let Ok(b) = self.edit() else {
            return false;
        };
        let motion = match key {
            0x4a if control => Start,
            0x4d if control => Finish,
            _ if control => return false,
            0x50 => Left,
            0x4f => Right,
            0x52 => Up,
            0x51 => Down,
            0x4a => Home,
            0x4d => End,
            0x28 => {
                if !b.enter(VIEW) {
                    self.report(Error::TooLarge);
                }
                return true;
            }
            0x2a | 0x4c => {
                b.delete(VIEW, key == 0x2a);
                return true;
            }
            0x29 => {
                self.panel = Panel::None;
                return true;
            }
            _ => return false,
        };
        b.navigate(VIEW, motion, m & mods::SHIFT != 0);
        true
    }
}
