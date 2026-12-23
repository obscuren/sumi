//! The requests of `security`.
use super::{tell::Said, *};
use sumi_proto::app::{
    consent::{ALL, BACKGROUND, GEOMETRY, OVERLAY},
    control::ResultCode as Code,
    permissions::{self, Operation, Query, Record},
};

/// Those of [`RIGHTS`].
const BITS: [u16; 3] = [OVERLAY, GEOMETRY, BACKGROUND];

fn names(rights: u16) -> Vec<String> {
    let all = RIGHTS.iter().zip(BITS);
    all.filter(|(_, bit)| rights & bit != 0)
        .map(|(name, _)| (*name).into())
        .collect()
}
pub(super) fn rights(r: &Record) -> Rights {
    let origin = if r.system {
        Origin::System
    } else {
        Origin::Home
    };
    Rights {
        place: Place {
            origin,
            directory: r.directory.into(),
        },
        allowed: names(r.allowed),
        denied: names(r.denied),
        live: names(r.live),
    }
}
/// As `appd` orders the list.
fn at(place: &Place) -> permissions::Place<'_> {
    permissions::Place {
        home: place.origin == Origin::Home,
        directory: &place.directory,
    }
}

impl<W: Wire> Talk<W> {
    pub fn rights(&mut self) -> io::Result<Vec<Rights>> {
        let (mut all, mut installed) = (Vec::<Rights>::new(), Vec::new());
        loop {
            let last = all.last().map(|r| at(&r.place));
            let op = Operation::List(last);
            match self.exchange(|serial, b| Query { serial, op }.encode(b))? {
                Some(Said::Code(Code::Stale, _)) => {
                    self.installed = installed;
                    return Ok(all);
                }
                Some(Said::Code(why, _)) => return Err(Refused(why).into()),
                // Only a later place, so that the list ends and hides no app.
                Some(Said::Rights(identity, r)) if Some(at(&r.place)) > last => {
                    installed.push((r.place.clone(), identity));
                    all.push(r);
                }
                _ => return self.lost(),
            }
        }
    }

    pub fn reset(&mut self, app: &Place, right: Option<&str>) -> io::Result<()> {
        let bits = match right {
            None => ALL,
            Some(name) => {
                let mut all = RIGHTS.iter().zip(BITS);
                let found = all.find(|(right, _)| **right == name);
                found.ok_or(io::ErrorKind::InvalidInput)?.1
            }
        };
        if self.installed.is_empty() {
            self.rights()?;
        }
        let found = self.installed.iter().find(|(place, _)| place == app);
        let Some(&(_, identity)) = found else {
            return Err(Refused(Code::Stale).into());
        };
        let op = Operation::Reset(identity, bits);
        match self.exchange(|serial, b| Query { serial, op }.encode(b))? {
            Some(Said::Code(Code::Reset, _)) => Ok(()),
            said => Err(self.refused(said)),
        }
    }
}
