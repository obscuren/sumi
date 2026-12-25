//! Which app opens a file. Choosing one grants nothing: the broker still decides whether the
//! app may start and what it gets.
//!
//! Apps define types, so a new app can bring answers of its own. The rules only ever add its
//! answers to those of the others. They never let it replace an app the user chose.
use crate::choices::{App, Choices};
use std::{collections::BTreeMap, slice::from_ref};
use sumi_bundle::{
    catalogue::{Catalogue, Entry, Location, Origin},
    types::{Meaning, Types, endings, sniff},
};
#[cfg(test)]
mod tests;
/// What a file can be.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Found {
    /// Every ending of the name that an app could claim as an extension, longest first. What
    /// the user said about one counts even while no app claims it.
    pub endings: Vec<String>,
    /// The longest of them that an app gave a type for. None if the system's table or the
    /// contents decided.
    pub extension: Option<String>,
    /// Several only when apps disagree, none when the type is unknown.
    pub meanings: Vec<Meaning>,
}
/// An app, and the file's type if this app opens it. The app may accept only a parent of
/// that type. For an unknown type `mime` is empty.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Candidate {
    pub at: Location,
    pub mime: String,
}
#[derive(Debug, PartialEq, Eq)]
pub enum Pick {
    App(Candidate),
    /// At least two: the apps the user chose, then the others, each the nearest type first.
    Ask(Vec<Candidate>),
    /// No app opens the type.
    Nothing,
    /// The type is unknown, so an app must be named.
    Unknown,
    /// The named app does not open the type.
    Unsupported,
}

pub fn find(types: &Types, apps: &Catalogue, name: &str, head: &[u8], whole: bool) -> Found {
    let (extension, meanings) = match types.of_name(readable(apps), name) {
        Some(named) => (named.extension, named.meanings),
        None => {
            let shown = sniff(head, whole).map(|mime| types.of_type(mime));
            (None, shown.into_iter().collect())
        }
    };
    Found {
        endings: endings(name),
        extension,
        meanings,
    }
}
/// `wanted` is the app the user named, which comes before any choice. `ask`: offer every app
/// that accepts a type or a parent, nearest first, if there are several.
pub fn pick<'a>(
    apps: impl Into<Apps<'a>>,
    choices: &Choices,
    found: &Found,
    wanted: Option<&Location>,
    ask: bool,
) -> Pick {
    let apps = apps.into();
    if let Some(at) = wanted {
        return named(&apps, choices, found, at).map_or(Pick::Unsupported, |mime| {
            let at = at.clone();
            Pick::App(Candidate { at, mime })
        });
    }
    if found.meanings.is_empty() {
        return Pick::Unknown;
    }
    let mut offer = Offer::new(&apps);
    if ask {
        offer.accepting(&found.meanings, None);
    } else {
        let counted = settled(&apps, choices, found).map_or(&found.meanings[..], from_ref);
        for meaning in counted {
            if !offer.chosen(choices, meaning) {
                offer.nearest(meaning);
            }
        }
    }
    offer.pick()
}
/// For an app on offer, how far the type it is offered for is from the file's, and that type.
type Fit<'a> = (usize, &'a str);
/// The apps on offer, each once with its best fit.
struct Offer<'a> {
    apps: &'a Apps<'a>,
    fits: Vec<Option<Fit<'a>>>,
    /// Types whose every app is on offer, each with its best fit. They are turned into apps only
    /// at the end. That keeps the work small when many apps give the file a type of their own
    /// and many accept them all.
    accepted: BTreeMap<&'a str, Fit<'a>>,
    /// The apps the user chose for the type or a parent.
    liked: Vec<bool>,
}
impl<'a> Offer<'a> {
    fn new(apps: &'a Apps<'a>) -> Self {
        Self {
            apps,
            fits: vec![None; apps.list.len()],
            accepted: BTreeMap::new(),
            liked: vec![false; apps.list.len()],
        }
    }
    fn add(&mut self, app: usize, fit: Fit<'a>) {
        self.fits[app] = Some(self.fits[app].map_or(fit, |old| old.min(fit)));
    }
    /// Offer the apps the user chose for this type, and say whether there are any. A choice for
    /// the type itself is the only answer. Without one, each line gives its nearest choice for a
    /// parent, since the apps that state the lines may disagree about the parents.
    fn chosen(&mut self, choices: &Choices, meaning: &'a Meaning) -> bool {
        let (apps, mime) = (self.apps, &meaning.mime);
        let own = of_type(apps, choices, meaning);
        let mut any = own.is_some();
        if let Some(app) = own {
            self.liked[app] = true;
            self.add(app, (0, mime));
        }
        for line in &meaning.lines {
            let holds = |far| Some((holds(apps, choices, &line[far..])?, far));
            for (nth, (app, far)) in (1..line.len()).filter_map(holds).enumerate() {
                // One that does not decide is still the user's if it is on offer for another
                // reason.
                self.liked[app] = true;
                if own.is_none() && nth == 0 {
                    self.add(app, (far, mime));
                    any = true;
                }
            }
        }
        any
    }
    /// Offer the apps that accept what is nearest to this type on any of its lines.
    fn nearest(&mut self, meaning: &'a Meaning) {
        let accepted = |t: &String| self.apps.accepting(t).next().is_some();
        let far = meaning
            .lines
            .iter()
            .filter_map(|line| line.iter().position(accepted))
            .min();
        if far.is_some() {
            self.accepting(from_ref(meaning), far);
        }
    }
    /// Offer the apps that accept what is this far from the type, or anything on its lines.
    fn accepting(&mut self, meanings: &'a [Meaning], only: Option<usize>) {
        for Meaning { mime, lines } in meanings {
            for (far, t) in lines.iter().flat_map(|line| line.iter().enumerate()) {
                if only.is_none_or(|only| far == only) {
                    let fit = self.accepted.entry(t).or_insert((far, mime));
                    *fit = (*fit).min((far, mime));
                }
            }
        }
    }
    /// The user's own apps come first, then the nearest type, then the order of the folders.
    fn pick(mut self) -> Pick {
        for (t, fit) in std::mem::take(&mut self.accepted) {
            for app in self.apps.accepting(t) {
                self.add(app, fit);
            }
        }
        let mut list: Vec<(bool, Fit, usize)> = self
            .fits
            .iter()
            .enumerate()
            .filter_map(|(app, fit)| fit.map(|fit| (!self.liked[app], fit, app)))
            .collect();
        list.sort_unstable_by_key(|(other, (far, _), app)| (*other, *far, *app));
        let mut list: Vec<Candidate> = list
            .into_iter()
            .map(|(_, (_, mime), app)| Candidate {
                at: self.apps.list[app].location.clone(),
                mime: mime.into(),
            })
            .collect();
        match list.len() {
            0 => Pick::Nothing,
            1 => Pick::App(list.remove(0)),
            _ => Pick::Ask(list),
        }
    }
}
/// The file's type if the app the user named opens it: what the user said the extension means
/// if the app accepts that, or else the nearest of the others. Empty for an unknown type, which
/// any app that opens files may be given.
fn named(apps: &Apps, choices: &Choices, found: &Found, at: &Location) -> Option<String> {
    let app = apps.at(at)?;
    if found.meanings.is_empty() {
        let accepts = &apps.list[app].manifest.files.accepts;
        return (!accepts.is_empty()).then(String::new);
    }
    let nearest = |of: &[Meaning]| {
        of.iter()
            .flat_map(|m| m.lines.iter().map(move |line| (line, &m.mime)))
            .filter_map(|(line, mime)| {
                let far = line.iter().position(|t| apps.accepts(app, t))?;
                Some((far, mime.clone()))
            })
            .min()
    };
    let (_, mime) = settled(apps, choices, found)
        .and_then(|meaning| nearest(from_ref(meaning)))
        .or_else(|| nearest(&found.meanings))?;
    Some(mime)
}
/// Keep `app` as the user's choice for this type of the file. If apps decide what the extension
/// means, keep that too, even if they agree now: one that disagrees may come later. No older
/// answer about the file may come before this one, so what a longer ending means goes. If no
/// extension decided the type, what any ending means goes.
pub fn remember(choices: &mut Choices, found: &Found, app: &Entry, mime: &str) {
    if !found.meanings.iter().any(|m| m.mime == mime) {
        return;
    }
    let decides = |e: &&String| Some(*e) == found.extension.as_ref();
    for older in found.endings.iter().take_while(|e| !decides(e)) {
        choices.extensions.remove(older);
    }
    if let Some(extension) = &found.extension {
        choices.extensions.insert(extension.clone(), mime.into());
    }
    let app = App {
        id: app.manifest.application.id.clone(),
        at: app.location.clone(),
    };
    choices.types.insert(mime.into(), app);
}
/// Drop every answer about this file: what any ending of its name means, and the apps for those
/// types and for the types it has now. A choice for a parent type stays, since it is also for
/// other files.
pub fn forget(choices: &mut Choices, found: &Found) {
    for ending in &found.endings {
        if let Some(mime) = choices.extensions.remove(ending) {
            choices.types.remove(&mime);
        }
    }
    for meaning in &found.meanings {
        choices.types.remove(&meaning.mime);
    }
}
/// The type the user said the extension means. It was kept together with an app for the type,
/// and counts only while that choice holds. Otherwise a new app could take the files by defining
/// a type whose app is gone.
fn settled<'a>(apps: &Apps, choices: &Choices, found: &'a Found) -> Option<&'a Meaning> {
    found.endings.iter().find_map(|ending| {
        let mime = choices.extensions.get(ending)?;
        let meaning = found.meanings.iter().find(|m| m.mime == *mime)?;
        of_type(apps, choices, meaning).map(|_| meaning)
    })
}
/// The app chosen for exactly this type, if that holds on any line. The user answered for the
/// type, so it does not matter which app says what makes the answer fit.
fn of_type(apps: &Apps, choices: &Choices, meaning: &Meaning) -> Option<usize> {
    let mut lines = meaning.lines.iter();
    lines.find_map(|line| holds(apps, choices, line))
}
/// The app chosen for the first type of `rest`, if it is still there and accepts that type or
/// one that follows. `rest` is the end of one line. For a parent type, no other line counts:
/// what another app says must not bring back a choice.
fn holds(apps: &Apps, choices: &Choices, rest: &[String]) -> Option<usize> {
    let choice = choices.types.get(rest.first()?)?;
    let app = apps.at(&choice.at)?;
    (apps.list[app].manifest.application.id == choice.id
        && rest.iter().any(|t| apps.accepts(app, t)))
    .then_some(app)
}
/// The bundles, `/applications` first and then by directory. A folder that could not be read
/// has none.
pub(crate) fn readable(apps: &Catalogue) -> impl Iterator<Item = &Entry> {
    [Origin::System, Origin::Home]
        .into_iter()
        .filter(|root| apps.online(*root))
        .flat_map(|root| apps.list(root))
}
/// The bundles with an index of what they accept. An app is its place in `list`.
pub struct Apps<'a> {
    list: Vec<&'a Entry>,
    accepts: Vec<(&'a str, usize)>,
}
impl<'a> From<&'a Catalogue> for Apps<'a> {
    fn from(apps: &'a Catalogue) -> Self {
        Self::new(readable(apps).collect())
    }
}
impl<'a> Apps<'a> {
    /// All but the bundles with these names, in either folder.
    pub(crate) fn without(apps: &'a Catalogue, names: fn(&str) -> bool) -> Self {
        let others = readable(apps).filter(|e| !names(&e.location.directory));
        Self::new(others.collect())
    }
    fn new(list: Vec<&'a Entry>) -> Self {
        let mut accepts: Vec<(&str, usize)> = list
            .iter()
            .enumerate()
            .flat_map(|(app, e)| e.manifest.files.accepts.iter().map(move |t| (&**t, app)))
            .collect();
        accepts.sort_unstable();
        Self { list, accepts }
    }
    fn at(&self, at: &Location) -> Option<usize> {
        self.list.binary_search_by(|e| e.location.cmp(at)).ok()
    }
    fn accepts(&self, app: usize, mime: &str) -> bool {
        self.accepts.binary_search(&(mime, app)).is_ok()
    }
    fn accepting(&self, mime: &str) -> impl Iterator<Item = usize> {
        let first = self.accepts.partition_point(|(t, _)| *t < mime);
        self.accepts[first..]
            .iter()
            .take_while(move |(t, _)| *t == mime)
            .map(|(_, app)| *app)
    }
}
