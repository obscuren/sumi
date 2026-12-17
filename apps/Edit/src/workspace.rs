use crate::editor::{Buffer, Motion, Tabs, ViewId, syntax::Language};
use kami::{
    Command, DocumentApp,
    document::{Close, Decision, DocumentId, Model, Progress, Ticket, View},
};
use sumi::document::{
    Error, Result,
    private::{PrivateEntry, PrivateFolder},
    selected::{File, Files, Selected},
};
use sumi_proto::{dir::publish::LIMIT, screen::mods};

mod io;

pub const VIEW: ViewId = ViewId(1);
const MAX_TABS: usize = 8;
pub const OPEN_PAGE: usize = 6;
impl kami::document::Revisioned for Buffer {
    fn revision(&self) -> u64 {
        Buffer::revision(self)
    }
    fn mark_saved(&mut self, revision: u64) {
        Buffer::mark_saved(self, revision);
    }
}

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
    Save(DocumentId, Option<Ticket>),
    Waiting,
    Confirm(Ticket),
}

#[derive(Default)]
pub struct Workspace {
    pub docs: DocumentApp<Buffer, File>,
    pub tabs: Tabs<DocumentId>,
    pub panel: Panel,
    pub picker_generation: std::rc::Rc<()>,
    pub status: String,
    pub folder: PrivateFolder,
    pub files: Vec<PrivateEntry>,
    pub page: usize,
    pub row_base: u64,
    pub numbers: bool,
    pub highlight: bool,
    reply: Option<kami::CloseReply>,
    before_close: Option<DocumentId>,
    provider: Files,
    io: Option<io::Operation>,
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
    #[cfg(all(test, unix))]
    pub fn preview(root: std::path::PathBuf) -> Self {
        Self {
            provider: Files::for_preview(root),
            ..Self::start()
        }
    }
    /// Kami reuses a closed window's slot. A pending close freezes every
    /// model, so defer cleanup until that decision has been resolved.
    pub fn reset_view(&mut self, view: ViewId) -> Result<()> {
        for &doc in self.tabs.keys() {
            self.docs.model_mut(doc)?.detach(view);
        }
        Ok(())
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
            Error::TooLarge if matches!(self.panel, Panel::Open | Panel::Save(..)) => {
                "Folder, path or file exceeds the supported limit"
            }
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
    pub fn browse(&mut self, folder: PrivateFolder) -> Result<()> {
        if !matches!(self.panel, Panel::Open | Panel::Save(..)) {
            return Err(Error::Stale);
        }
        let mut files = self.provider.list_in(&folder)?;
        if matches!(self.panel, Panel::Save(..)) {
            files.retain(|entry| matches!(entry, PrivateEntry::Folder(_)));
        }
        self.set_listing(folder, files)
    }
    fn set_listing(&mut self, folder: PrivateFolder, files: Vec<PrivateEntry>) -> Result<()> {
        // A retired page must never resolve to the same numeric rows in
        // a new listing, including when a folder is refreshed in place.
        let base = self
            .row_base
            .checked_add(self.files.len() as u64)
            .ok_or(Error::TooLarge)?;
        base.checked_add(files.len() as u64)
            .ok_or(Error::TooLarge)?;
        self.row_base = base;
        self.folder = folder;
        self.files = files;
        self.page = 0;
        self.status.clear();
        Ok(())
    }
    fn picker(&mut self, panel: Panel) {
        // Reopening Save As on the same revision is a new interaction.
        self.picker_generation = Default::default();
        self.panel = panel;
        self.page = 0;
        // An unavailable listing must not abandon a pending dirty close.
        // Leave Up, Cancel and explicit filename entry available.
        if let Err(e) = self.browse(self.folder.clone()) {
            let _ = self.set_listing(self.folder.clone(), Vec::new());
            self.report(e);
        }
    }
    pub fn create_folder(&mut self, name: &str) -> Result<()> {
        if !matches!(self.panel, Panel::Open | Panel::Save(..)) {
            return Err(Error::Stale);
        }
        let folder = self.provider.create_folder(&self.folder, name)?;
        self.browse(folder)
    }
    pub fn open_rows(&self) -> impl Iterator<Item = (u64, &PrivateEntry)> {
        self.files
            .iter()
            .enumerate()
            .skip(self.page * OPEN_PAGE)
            .take(OPEN_PAGE)
            .map(|(i, e)| (self.row_base + i as u64 + 1, e))
    }
    fn row(&self, key: u64) -> Option<&PrivateEntry> {
        self.open_rows()
            .find(|&(id, _)| id == key)
            .map(|(_, entry)| entry)
    }
    pub fn row_enabled(&self, key: u64, open: bool) -> bool {
        self.panel == Panel::Open
            && self.row(key).is_some_and(|entry| {
                !open
                    || matches!(entry, PrivateEntry::Folder(_))
                    || self.tabs.keys().len() < MAX_TABS
            })
    }
    pub fn act_on_rows(&mut self, keys: &[u64], open: bool) -> Result<()> {
        if keys.is_empty()
            || (open && keys.len() != 1)
            || !keys.iter().all(|&key| self.row_enabled(key, open))
        {
            return Err(Error::Stale);
        }
        // Never reinterpret an old row index against a changed directory.
        let current = self.provider.list_in(&self.folder)?;
        if current != self.files {
            self.set_listing(self.folder.clone(), current)?;
            self.status = "Folder changed. Select again.".into();
            return Ok(());
        }
        if open {
            let entry = self.row(keys[0]).ok_or(Error::Stale)?.clone();
            return self.choose_entry(&entry);
        }
        let mut paths = Vec::new();
        for (key, entry) in self.open_rows() {
            if keys.contains(&key) {
                let (PrivateEntry::Folder(name) | PrivateEntry::File(name)) = entry;
                let path = self.folder.path();
                paths.push(if path.is_empty() {
                    name.clone()
                } else {
                    format!("{path}/{name}")
                });
            }
        }
        self.clipboard = paths.join("\n");
        self.status = format!("Copied {} private path(s) to Edit", paths.len());
        Ok(())
    }
    pub fn choose_entry(&mut self, entry: &PrivateEntry) -> Result<()> {
        if !self.files.contains(entry) {
            return Err(Error::Stale);
        }
        match entry {
            PrivateEntry::Folder(name) => self.browse(self.folder.child(name)?),
            PrivateEntry::File(name) if self.panel == Panel::Open => {
                if self.tabs.keys().len() >= MAX_TABS {
                    return Err(Error::Busy);
                }
                let file = File::Private(self.folder.file(name)?);
                self.load(Some(file))
            }
            _ => Err(Error::Stale),
        }
    }
    /// Open only after the broker's transfer is verified. Keep the starter
    /// tab intact until the incoming model has loaded successfully.
    pub fn selected(&mut self, selected: Selected) -> Result<()> {
        if matches!(self.panel, Panel::Confirm(_) | Panel::Save(..)) {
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
        // Selected already owns a verified snapshot. The launch protocol
        // requires a synchronous success or refusal for that transfer.
        let file = sumi::document::Document::open(&mut self.provider, File::Selected(selected))?;
        self.receive_file(file)
    }
    pub fn resume(&mut self) -> Result<()> {
        if std::env::var_os("SUMI_PRIVATE_BOOKMARK").is_some() {
            self.load(None)?;
        }
        Ok(())
    }
    pub fn remember(&self) -> Result<()> {
        let doc = self
            .docs
            .file(self.active())
            .filter(|file| !file.is_selected() && !self.buffer().dirty());
        sumi::document::selected::remember(doc)
    }
    fn receive_file(&mut self, file: sumi::document::Document<File>) -> Result<()> {
        let starter = self.initial.filter(|v| {
            self.tabs.keys() == [v.document]
                && self.docs.file(v.document).is_none()
                && self.buffer().text().is_empty()
                && !self.buffer().dirty()
                && !self.buffer().can_redo()
        });
        let target = self.docs.open_loaded(1, file)?;
        self.initial = None;
        if let Some(view) = starter {
            let Progress::Ready(ticket) = self.docs.begin(Close::Tab(view))? else {
                unreachable!("starter is clean")
            };
            self.docs.commit(ticket)?;
            self.tabs.detach(&view.document);
        }
        self.switch(target.document)?;
        if self.needs_destination(self.active()) {
            self.status = "Read-only source. Save creates a private copy.".into();
        }
        Ok(())
    }
    fn needs_destination(&self, id: DocumentId) -> bool {
        self.docs.file(id).is_none_or(|file| file.is_selected())
    }
    pub fn modal(&self) -> bool {
        matches!(
            self.panel,
            Panel::Confirm(_) | Panel::Save(_, Some(_)) | Panel::Waiting
        )
    }
    pub fn dismiss(&mut self) -> Result<()> {
        match self.panel {
            Panel::Save(_, Some(t)) | Panel::Confirm(t) => self.resolve(t, Decision::Cancel),
            Panel::Waiting => Err(Error::Busy),
            _ => {
                self.panel = Panel::None;
                Ok(())
            }
        }
    }
    pub fn save_copy(&mut self, name: &str) -> Result<()> {
        let Panel::Save(id, ticket) = self.panel else {
            return Err(Error::Stale);
        };
        self.folder.file(name)?;
        self.queue_save(id, Some(name.to_owned()), ticket)
    }
    pub fn request_close(&mut self, close: Close, reply: kami::CloseReply) {
        if !self.can_close_tab() {
            self.close_after_save(close, reply);
            return;
        }
        self.abandon_io();
        match self.docs.begin(close) {
            Ok(progress) => {
                self.reply = Some(reply);
                if let Err(e) = self.finish(progress) {
                    self.report(e);
                }
            }
            Err(_) => reply(false),
        }
    }
    pub fn abort(&mut self, attempt: sumi::lifecycle::Attempt) {
        self.abort_waiting_close(attempt);
        if self.docs.abort_session(attempt) {
            self.abandon_io();
            self.reply = None;
            self.panel = Panel::None;
            self.status = "Session termination cancelled".into();
        }
    }
    pub fn tab_enabled(&self, id: DocumentId, c: &Command) -> bool {
        if self.modal() || !self.tabs.keys().contains(&id) {
            return false;
        }
        let Some(model) = self.docs.model(id) else {
            return false;
        };
        match c {
            Command::Save | Command::SaveAs => !model.read_only() && self.io.is_none(),
            Command::Close => self.can_close_tab(),
            Command::Custom(name) if name == "kami.close-others" => {
                self.can_close_tab() && self.tabs.keys().len() > 1
            }
            _ => false,
        }
    }
    pub fn tab_command(&mut self, id: DocumentId, c: &Command) -> Result<()> {
        if !self.tab_enabled(id, c) {
            return Err(Error::Busy);
        }
        self.status.clear();
        match c {
            Command::Save if !self.needs_destination(id) => {
                self.queue_save(id, None, None)?;
            }
            Command::Save | Command::SaveAs => self.picker(Panel::Save(id, None)),
            Command::Close | Command::Custom(_) => {
                let view = View {
                    window: 1,
                    document: id,
                };
                let close = if *c == Command::Close {
                    Close::Tab(view)
                } else {
                    Close::Others(view)
                };
                self.abandon_io();
                let progress = self.docs.begin(close)?;
                self.before_close = Some(self.active());
                self.finish(progress)?;
            }
            _ => return Err(Error::Invalid),
        }
        Ok(())
    }
    fn finish(&mut self, p: Progress) -> Result<()> {
        self.panel = Panel::None;
        match p {
            Progress::Cancelled => {
                if let Some(id) = self.before_close.take() {
                    self.switch(id)?;
                }
                if let Some(reply) = self.reply.take() {
                    reply(false);
                }
            }
            Progress::Prompt(ticket, id) => {
                self.tabs.open(id);
                self.status.clear();
                self.panel = Panel::Confirm(ticket);
            }
            Progress::Ready(_) if self.reply.is_some() => {
                // Keep all models frozen until WillClose drops this window or
                // the coordinator aborts, even for an initially clean window.
                self.panel = Panel::Waiting;
                self.reply.take().unwrap()(true);
            }
            Progress::Ready(t) => {
                let close = self.docs.commit(t)?;
                let previous = self.before_close.take();
                match close {
                    Close::Tab(view) => {
                        self.tabs.detach(&view.document);
                        if let Some(id) = previous.filter(|&id| id != view.document) {
                            self.tabs.open(id);
                        }
                    }
                    Close::Others(keep) => {
                        for id in self.tabs.keys().to_vec() {
                            if id != keep.document {
                                self.tabs.detach(&id);
                            }
                        }
                    }
                    _ => unreachable!("window and session closures have a lifecycle reply"),
                }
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
        if choice == Decision::Save && self.needs_destination(self.active()) {
            self.picker(Panel::Save(self.active(), Some(t)));
            return Ok(());
        }
        if choice == Decision::Save {
            return self.queue_save(self.active(), None, Some(t));
        }
        self.resolve(t, choice)
    }
    fn resolve(&mut self, t: Ticket, choice: Decision) -> Result<()> {
        let progress = self.docs.decide(t, choice, &mut self.provider);
        match progress {
            Ok(p) => self.finish(p),
            Err(e) => {
                self.finish(Progress::Cancelled)?;
                Err(e)
            }
        }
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
        if matches!(c, Command::Save | Command::SaveAs | Command::Close) {
            return self.tab_enabled(self.active(), c);
        }
        if self.buffer().read_only() && matches!(c, Command::Cut | Command::Paste) {
            return false;
        }
        if self.modal() {
            return false;
        }
        match c {
            Command::Open => self.io.is_none(),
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
            Command::Open => self.picker(Panel::Open),
            Command::Save | Command::SaveAs | Command::Close => {
                return self.tab_command(self.active(), c);
            }
            Command::Find => self.panel = Panel::Find,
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
        self.input_at(VIEW, text)
    }
    pub fn input_at(&mut self, view: ViewId, text: &str) -> bool {
        if !text
            .chars()
            .any(|c| c.is_control() && !matches!(c, '\r' | '\n' | '\t'))
            && let Ok(b) = self.edit()
        {
            if (b.text().len() - b.selected(view).len()).saturating_add(text.len()) > LIMIT {
                self.report(Error::TooLarge);
            } else {
                let accepted = b.insert(view, text);
                #[cfg(all(feature = "slow-storage-test", target_os = "sumi"))]
                if accepted {
                    self.note_input();
                }
                self.status.clear();
                return accepted;
            }
        }
        false
    }
    pub fn point(&mut self, row: usize, col: usize) {
        self.point_at(VIEW, row, col)
    }
    pub fn point_at(&mut self, view: ViewId, row: usize, col: usize) {
        if let Ok(b) = self.edit() {
            let pos = b.offset(row, col).unwrap_or(b.text().len());
            b.select(view, pos, pos);
        }
    }
    pub fn key(&mut self, key: u16, m: u16) -> bool {
        self.key_at(VIEW, key, m)
    }
    pub fn key_at(&mut self, view: ViewId, key: u16, m: u16) -> bool {
        use Motion::*;
        if key == 0x29 && m == 0 && self.io.is_some() {
            if let Err(e) = self.cancel_io() {
                self.report(e);
            }
            return true;
        }
        let control = m & mods::CTRL != 0;
        if control && matches!(key, 0x4b | 0x4e) && !self.modal() {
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
                if !b.enter(view) {
                    self.report(Error::TooLarge);
                }
                return true;
            }
            0x2a | 0x4c => {
                b.delete(view, key == 0x2a);
                return true;
            }
            0x29 => {
                self.panel = Panel::None;
                return true;
            }
            _ => return false,
        };
        b.navigate(view, motion, m & mods::SHIFT != 0);
        true
    }
}
