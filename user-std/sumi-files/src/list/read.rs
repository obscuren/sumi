//! Asking the disk what is in a folder.
#[cfg(not(target_os = "sumi"))]
mod host;
#[cfg(target_os = "sumi")]
mod service;
#[cfg(any(test, target_os = "sumi"))]
mod status;
#[cfg(any(test, target_os = "sumi"))]
mod turns;

#[cfg(not(target_os = "sumi"))]
use host::Open;
#[cfg(not(target_os = "sumi"))]
pub(crate) use host::trouble;
#[cfg(target_os = "sumi")]
use service::Open;
#[cfg(target_os = "sumi")]
pub(crate) use service::{Connection, trouble};

use super::{Change, Kind, Meta, Trouble};
use crate::{name::letters, place::Place};

/// How many entries are asked about before the rows on screen are looked at again.
const PIECE: usize = 64;

/// A folder, as its service tells of it.
trait Folder {
    fn names(&mut self) -> Result<Vec<(String, Kind)>, Trouble>;
    /// What has this name now.
    fn look(&mut self, name: &str) -> Result<(Kind, Meta), Trouble>;
    /// Whether the service of the folder did not answer in time, so that it is not asked again.
    fn silent(&self) -> bool;
}

/// Reads the folder `place`: first tells all names, then size and time of each, in pieces.
///
/// `first` gives the names in the rows on screen. It is asked before each piece, and these come
/// before the others. Once `stop` says yes, nothing more is told. An answer that is due then is
/// still waited for, which takes some ten seconds if the service hangs.
///
/// An error means that nothing was told. When the names are there, all else that goes wrong is told
/// with the name that it is about, and each name gets its answer.
pub fn read(
    place: &Place,
    first: &dyn Fn() -> Vec<String>,
    stop: &dyn Fn() -> bool,
    tell: &mut dyn FnMut(Change),
) -> Result<(), Trouble> {
    if stop() {
        return Ok(());
    }
    from(&mut Open::new(place)?, first, stop, tell)
}

/// What is at `place` now.
pub(crate) fn look(place: &Place) -> Result<(Kind, Meta), Trouble> {
    // The root is looked up in itself, without a name.
    let folder = place.parent().unwrap_or_else(Place::root);
    Open::new(&folder)?.look(place.name().unwrap_or_default())
}

fn from(
    folder: &mut dyn Folder,
    first: &dyn Fn() -> Vec<String>,
    stop: &dyn Fn() -> bool,
    tell: &mut dyn FnMut(Change),
) -> Result<(), Trouble> {
    if stop() {
        return Ok(());
    }
    let names = folder.names()?;
    if stop() {
        return Ok(());
    }
    // As the rows are by name.
    let mut all = names.clone();
    all.sort_by_cached_key(|(name, _)| (letters(name), name.clone()));
    let mut open = vec![true; all.len()];
    let mut next = 0;
    tell(Change::Names(names));
    while next < all.len() {
        if stop() {
            return Ok(());
        }
        let mut wanted = first().into_iter().filter_map(|name| {
            let wanted = (letters(&name), &name);
            all.binary_search_by(|(name, _)| (letters(name), name).cmp(&wanted))
                .ok()
        });
        let mut others = Vec::new();
        let mut piece = Vec::new();
        while piece.len() < PIECE {
            let at = match wanted.next() {
                Some(at) => at,
                None if next < all.len() => {
                    next += 1;
                    next - 1
                }
                None => break,
            };
            if !std::mem::take(&mut open[at]) {
                continue;
            }
            if stop() {
                return Ok(());
            }
            let (name, kind) = &all[at];
            let told = if folder.silent() {
                Err(Trouble::NotAnswered)
            } else {
                folder.look(name)
            };
            let told = told.map(|(now, meta)| {
                if now != *kind {
                    others.push(Change::Added(name.clone(), now));
                }
                meta
            });
            piece.push((name.clone(), told));
        }
        if piece.is_empty() {
            break;
        }
        for change in others.into_iter().chain([Change::Meta(piece)]) {
            if stop() {
                return Ok(());
            }
            tell(change);
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests;
