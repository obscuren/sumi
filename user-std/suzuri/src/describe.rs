//! What the terminal answers when the desktop asks what is in its window: the title, the folder
//! and the output that is selected. A terminal often shows private things, so of all else it says
//! only that it is not told.
//!
//! When it answers is as in Kami (`runtime/describing.rs`): never unasked, and only while the window is on
//! the desktop, also if others cover it. All it says fits in one part, so nothing is kept for a later question.
use std::hash::{BuildHasher, DefaultHasher, Hash, Hasher, RandomState};
use sumi_exchange::{
    semantics::{Bounds, Node, Role, Snapshot, Subject, Surface, Thing},
    wire::{Message, ReadError},
};
use sumi_proto::window::OFF_DESK;
use sumi_term::screen::InView;

const WINDOW: u64 = 1;
const OUTPUT: u64 = 2;
pub const NOT_TOLD: &str =
    "The output of this terminal is told only where it is selected and in view.";
pub const PART_TOLD: &str =
    "Of the output of this terminal only what is selected and in view is told.";
/// Stands where the start of a text is missing, as in Kami.
const MISSING: char = '…';

/// `Message::Describe`.
#[derive(Clone, Copy)]
pub struct Asked {
    pub serial: u64,
    pub window: u64,
    pub part: u16,
}
/// What the desktop last said of the window.
#[derive(Clone, Copy)]
pub struct Shown {
    pub surface: Surface,
    /// Width and height. There is none before the first `Configure`.
    pub size: Option<(u32, u32)>,
    /// It is on the desktop that is shown, also if other windows cover it. Not if it is minimised or on
    /// another desktop, and not while the screen is locked or shows a question of the system.
    pub on_desk: bool,
    /// The terminal is ready to end, and nobody looks at it any more.
    pub ending: bool,
}
impl Shown {
    /// `Activity::main_visibility`. Before the first picture there is none.
    pub fn heard(&mut self, visibility: u8) {
        self.on_desk = visibility != OFF_DESK
    }
}

#[derive(Default)]
pub struct Describing {
    folder: Option<String>,
    /// Random, so that a program cannot choose a text that leaves the revision as it is.
    keys: RandomState,
    told: Option<u64>,
    revision: u64,
}
impl Describing {
    /// The terminal has a new label. Fude gives the folder before each prompt. Any other program
    /// can give a label too, and nobody can tell which it was. So only what looks like a folder
    /// is told as one.
    pub fn labelled(&mut self, label: &str) {
        let label = label.trim();
        let folder = label == "~" || label.starts_with("~/") || label.starts_with('/');
        self.folder = folder.then(|| label.into())
    }
    /// `marked` is called only if the window can be told. It gives all of the selected text to the
    /// hasher and returns what is in view.
    pub fn answer(
        &mut self,
        asked: Asked,
        window: Shown,
        title: &str,
        marked: impl FnOnce(&mut DefaultHasher) -> Option<InView>,
    ) -> Message {
        match self.tell(asked, window, title, marked) {
            Ok(part) => Message::Described(asked.serial, part),
            Err(why) => Message::ReadFailed(asked.serial, why),
        }
    }
    fn tell(
        &mut self,
        asked: Asked,
        window: Shown,
        title: &str,
        marked: impl FnOnce(&mut DefaultHasher) -> Option<InView>,
    ) -> Result<Vec<u8>, ReadError> {
        if asked.window != window.surface.window || window.ending {
            return Err(ReadError::Gone);
        }
        let size = window.size.filter(|_| window.on_desk);
        let size = size.ok_or(ReadError::NotNow)?;
        if asked.part != 0 {
            return Err(ReadError::NoAnswer);
        }
        // All of the selection counts, so scrolling is no change.
        let mut hasher = self.keys.build_hasher();
        (title, &self.folder).hash(&mut hasher);
        let selected = marked(&mut hasher);
        selected.is_some().hash(&mut hasher);
        let told = Some(hasher.finish());
        if self.told != told {
            self.told = told;
            self.revision += 1
        }
        let (folder, selected) = (self.folder.as_deref(), selected.as_ref());
        let s = describe(window.surface, size, title, folder, selected, self.revision);
        match s.parts().map(<[Vec<u8>; 1]>::try_from) {
            Ok(Ok([part])) => Ok(part),
            _ => Err(ReadError::NotDescribed),
        }
    }
}
/// `selected` is `None` if nothing selected is in view.
pub fn describe(
    surface: Surface,
    (w, h): (u32, u32),
    title: &str,
    folder: Option<&str>,
    selected: Option<&InView>,
    revision: u64,
) -> Snapshot {
    let bounds = Some(Bounds { x: 0, y: 0, w, h });
    let node = |id, parent, role, label: &str| Node {
        label: label.into(),
        bounds,
        ..Node::new(id, parent, role)
    };
    let line = if selected.is_some() {
        PART_TOLD
    } else {
        NOT_TOLD
    };
    let mut s = Snapshot::new(surface, revision);
    s.nodes = vec![
        node(WINDOW, None, Role::Group, title),
        node(OUTPUT, Some(WINDOW), Role::Text, line),
    ];
    s.open = folder.map(|name| Thing {
        kind: "folder".into(),
        name: name.into(),
        ..Thing::default()
    });
    if let Some(selected) = selected {
        let mut text = String::new();
        if selected.above {
            text.push(MISSING)
        }
        // The sign is no part of what was selected, so it must not hide how much is missing.
        let total = (text.len() + selected.total) as u64;
        text.push_str(&selected.text);
        s.subject = Subject::Text {
            node: OUTPUT,
            text,
            total,
        }
    }
    s.fit();
    s
}
