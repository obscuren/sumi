use sumi_exchange::program::Program;
/// Only entries returned by the session broker can be selected. A label
/// cannot be treated as an executable path or as text for a shell.
#[derive(Default)]
pub struct Launcher {
    all: Vec<Program>,
    matches: Vec<usize>,
    pub(crate) query: String,
    pub(crate) selected: usize,
    pub(crate) terminal: bool,
    pub(crate) drafting: bool,
    explicit: bool,
    stale: bool,
    /// Open, and still without the list that was asked for then.
    pub(crate) reading: bool,
    details: Option<u64>,
    // Broker keys live for one launcher connection. A reinstall gets a
    // fresh key even if all the displayed metadata remains unchanged.
    pins: std::collections::BTreeSet<u64>,
    defaults_applied: bool,
    fresh_catalogue: bool,
}
impl Launcher {
    pub const WIDTH: u32 = 500;
    pub const HEIGHT: u32 = 320;
    pub(crate) const FIRST: i32 = 49;
    pub(crate) const ROW: i32 = 30;
    pub fn height(&self) -> u32 {
        if self.details().is_some() {
            300
        } else {
            80 + Self::ROW as u32 * self.visible().count().max(1) as u32
        }
    }
    #[cfg(any(test, target_os = "sumi"))]
    pub(crate) fn terminal_selection(
        &self,
        serial: u64,
    ) -> Option<sumi_exchange::program::Message> {
        use sumi_exchange::program::{Message, valid_draft};
        if !self.terminal {
            return None;
        }
        if self.drafting || self.eligible()?.is_command() {
            return self.selection(serial);
        }
        // Never feed display names or free-form metadata to a shell. Only
        // suggest an explicit catalogue route, for review in Suzuri.
        let item = self.eligible()?;
        let name = item.directory.strip_suffix(".app")?;
        if name.is_empty()
            || !name
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"._- ".contains(&b))
        {
            return None;
        }
        // The shell expands the tilde only outside quotes.
        let folder = if item.home {
            "~/applications"
        } else {
            "/applications"
        };
        let quote = if name.contains(' ') { "'" } else { "" };
        let line = format!("open {folder}/{quote}{name}.app{quote}");
        valid_draft(&line).then_some(Message::Terminal(serial, Some(line)))
    }
    /// Never resolve a context target by title, even during a rescan.
    pub fn details(&self) -> Option<&Program> {
        let id = self.details?;
        self.current().filter(|p| p.id == id && !self.stale)
    }
    pub fn toggle_details(&mut self) {
        self.details = if self.details.is_some() || self.stale {
            None
        } else {
            self.current().filter(|p| !p.is_command()).map(|p| p.id)
        };
    }
    pub fn pinned(&self, id: u64) -> bool {
        self.pins.contains(&id)
    }
    pub fn toggle_pin(&mut self) {
        let Some(id) = self.details().filter(|p| p.available).map(|p| p.id) else {
            return;
        };
        if !self.pins.remove(&id) {
            self.pins.insert(id);
        }
        // Keep the details and the prior launch eligibility on this same
        // installation even though its position in the results changed.
        let explicit = self.explicit;
        self.filter();
        if let Some(i) = self.matches.iter().position(|&i| self.all[i].id == id) {
            self.selected = i;
            self.explicit = explicit;
            self.details = Some(id);
        }
    }
    pub fn point(&mut self, x: i32, y: i32, secondary: bool) {
        if self.details.is_some() {
            if !secondary && (18..268).contains(&x) && (218..246).contains(&y) {
                self.toggle_pin();
            } else {
                self.details = None;
            }
            return;
        }
        if !(10..Self::WIDTH as i32 - 10).contains(&x) || y < Self::FIRST {
            return;
        }
        let row = self
            .visible()
            .nth(((y - Self::FIRST) / Self::ROW) as usize)
            .map(|(i, p)| (i, p.id, p.is_command()));
        if let Some((index, id, command)) = row {
            self.selected = index;
            self.explicit = true;
            self.stale = false;
            self.details = (secondary && !command).then_some(id);
        }
    }
    fn filter(&mut self) {
        self.details = None;
        self.selected = 0;
        self.explicit = false;
        self.stale = false;
        if self.drafting || self.reading {
            self.matches.clear();
            return;
        }
        let s = self.query.trim().to_lowercase();
        let rank = |p: &Program| {
            [&p.title, &p.directory, &p.bundle]
                .into_iter()
                .map(|name| {
                    let key = name.to_lowercase();
                    if s.is_empty() || key == s {
                        0
                    } else if key.starts_with(&s) {
                        1
                    } else if key.contains(&s) {
                        2
                    } else {
                        3
                    }
                })
                .min()
                .unwrap()
        };
        self.matches = (0..self.all.len())
            .filter(|&i| rank(&self.all[i]) < 3)
            .collect();
        self.matches.sort_by_cached_key(|&i| {
            let p = &self.all[i];
            (
                rank(p),
                p.is_command(),
                !self.pins.contains(&p.id),
                p.title.to_lowercase(),
                p.directory.clone(),
            )
        });
    }
    pub fn toggle_mode(&mut self) {
        if self.terminal {
            self.drafting = !self.drafting;
            self.query.clear();
            self.filter();
        }
    }
    pub fn selection(&self, serial: u64) -> Option<sumi_exchange::program::Message> {
        use sumi_exchange::program::{Message, valid_draft};
        if self.drafting {
            return valid_draft(&self.query)
                .then(|| Message::Terminal(serial, Some(self.query.clone())));
        }
        let row = self.eligible()?;
        if row.is_command() {
            return Some(Message::Terminal(serial, Some(row.draft()?)));
        }
        Some(Message::Open(serial, row.id))
    }
    #[cfg(any(test, target_os = "sumi"))]
    pub(crate) fn favourites(&self) -> Vec<(u64, String)> {
        self.all
            .iter()
            .filter(|p| p.available && self.pinned(p.id))
            .map(|p| (p.id, p.title.clone()))
            .collect()
    }
    #[cfg(any(test, target_os = "sumi"))]
    pub(crate) fn unpin(&mut self, id: u64) {
        if self.pins.remove(&id) {
            self.filter();
        }
    }
    pub fn reset(&mut self) {
        self.drafting = false;
        self.query.clear();
        self.filter();
    }
    /// Start afresh, without the rows of the old list. They come with
    /// [`Self::listed`]. Text typed until then picks from the new ones.
    #[cfg(any(test, target_os = "sumi"))]
    pub(crate) fn open(&mut self) {
        self.reading = true;
        self.reset();
    }
    /// The last [`Self::refresh`] had the list that this opening asked for.
    #[cfg(any(test, target_os = "sumi"))]
    pub(crate) fn listed(&mut self) {
        if std::mem::take(&mut self.reading) {
            self.filter();
        }
    }
    /// The broker drops publications while invalidating the old book.
    /// Even an unchanged empty list needs publication after a new scan.
    #[cfg(any(test, target_os = "sumi"))]
    pub(crate) fn pin_update(
        &mut self,
        scanning: bool,
        previous: &[(u64, String)],
    ) -> Option<Vec<(u64, String)>> {
        if scanning {
            return (!previous.is_empty()).then(Vec::new);
        }
        let pins = self.favourites();
        (std::mem::take(&mut self.fresh_catalogue) || pins != previous).then_some(pins)
    }
    pub fn refresh(&mut self, mut rows: Vec<Program>) {
        self.fresh_catalogue = true;
        rows.retain(|p| !p.is_command() || (self.terminal && p.draft().is_some()));
        let old = self.current().map(|p| (p.id, p.draft()));
        let explicit = self.explicit;
        let stale = self.stale;
        // Only a favourite can follow a rotated key. Never carry the
        // selection, details target or launch eligibility across a rescan.
        self.pins = self
            .all
            .iter()
            .filter(|p| self.pinned(p.id))
            .filter_map(|old| {
                rows.iter()
                    .find(|new| {
                        new.available
                            && (new.id == old.id
                                || (old.favourite().is_some()
                                    && old.favourite() == new.favourite()
                                    && old.home == new.home
                                    && old.directory == new.directory
                                    && old.bundle == new.bundle))
                    })
                    .map(|p| p.id)
            })
            .collect();
        // The default is the installed system editor, never a lookalike
        // in a home catalogue. A later reinstall requires a fresh pin.
        if !self.defaults_applied && !rows.is_empty() {
            self.defaults_applied = true;
            if let Some(editor) = rows
                .iter()
                .find(|p| p.available && !p.home && !p.is_command() && p.bundle == "org.sumi.edit")
            {
                self.pins.insert(editor.id);
            }
        }
        self.all = rows;
        self.filter();
        // A temporary empty list cannot count as a fresh user selection.
        self.stale = stale;
        if let Some((id, draft)) = old {
            if let Some(i) = self
                .matches
                .iter()
                .position(|&i| self.all[i].id == id && self.all[i].draft() == draft)
            {
                self.selected = i;
                self.explicit = explicit;
            } else {
                self.stale = true;
            }
        }
    }
    pub fn insert(&mut self, s: &str) {
        if self.drafting && !s.bytes().all(|b| (0x20..=0x7e).contains(&b)) {
            return;
        }
        if self.query.len() + s.len() <= 128 && !s.chars().any(char::is_control) {
            self.query.push_str(s);
            self.filter();
        }
    }
    pub fn backspace(&mut self) {
        self.query.pop();
        self.filter();
    }
    pub fn step(&mut self, delta: i32) {
        self.details = None;
        if self.matches.is_empty() {
            return;
        }
        self.selected = (self.selected as i64 + i64::from(delta))
            .rem_euclid(self.matches.len() as i64) as usize;
        self.explicit = true;
        self.stale = false;
    }
    fn current(&self) -> Option<&Program> {
        self.matches.get(self.selected).map(|&i| &self.all[i])
    }
    pub fn chosen(&self) -> Option<u64> {
        self.eligible().filter(|p| !p.is_command()).map(|p| p.id)
    }
    pub(crate) fn eligible(&self) -> Option<&Program> {
        let p = self.current()?;
        if self.stale
            || !p.available
            || (!self.explicit
                && self
                    .matches
                    .iter()
                    .filter(|&&i| self.all[i].title.eq_ignore_ascii_case(&p.title))
                    .count()
                    > 1)
        {
            return None;
        }
        Some(p)
    }
    pub fn visible(&self) -> impl Iterator<Item = (usize, &Program)> {
        self.matches
            .iter()
            .enumerate()
            .skip(
                self.selected
                    .saturating_sub(4)
                    .min(self.matches.len().saturating_sub(8)),
            )
            .take(8)
            .map(|(i, &j)| (i, &self.all[j]))
    }
}
