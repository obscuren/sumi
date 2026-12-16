//! User-session state. Active entries and archived notices have
//! independent limits. Failed changes do not consume replacement tokens.
use std::collections::{BTreeMap, VecDeque};
use sumi_exchange::{
    Error, Result,
    notice::{Message, Notice, Preview},
};
use sumi_proto::app::Instance;
const SECOND: u64 = 1_000_000_000;
const LIMIT: usize = 16;
const HISTORY: usize = 32;
struct Row {
    owner: Instance,
    value: Preview,
    expires: u64,
    bytes: usize,
}
pub struct Inbox {
    session: u64,
    last: u64,
    rows: Vec<Row>,
    history: VecDeque<Row>,
    rate: BTreeMap<Instance, (u64, u8)>,
    quiet: bool,
    protected: bool,
}
impl Inbox {
    pub fn new(session: u64) -> Self {
        Self {
            session,
            last: 0,
            rows: vec![],
            history: VecDeque::new(),
            rate: BTreeMap::new(),
            quiet: false,
            protected: false,
        }
    }
    pub fn is_quiet(&self) -> bool {
        self.quiet
    }
    pub fn quiet(&mut self, quiet: bool) {
        self.quiet = quiet;
    }
    pub fn protect(&mut self, protected: bool) {
        self.protected = protected;
    }
    pub fn post(&mut self, owner: Instance, source: &str, notice: Notice, now: u64) -> Result<u64> {
        if self.session == 0 || owner.session != self.session || owner.serial == 0 {
            return Err(Error::Denied);
        }
        let token = self.last.checked_add(1).ok_or(Error::TooLarge)?;
        let expires = now
            .checked_add(u64::from(notice.seconds) * SECOND)
            .ok_or(Error::Invalid)?;
        let value = Preview {
            token,
            source: source.into(),
            notice,
        };
        let bytes = Message::Display(Some(value.clone())).encode()?.len();
        self.expire(now);
        let same = |r: &Row| r.owner == owner && r.value.notice.key == value.notice.key;
        let (start, count) = self
            .rate
            .get(&owner)
            .copied()
            .filter(|(at, _)| now.saturating_sub(*at) < SECOND)
            .unwrap_or((now, 0));
        if count >= 8
            || self.rate.len() >= 64 && !self.rate.contains_key(&owner)
            || self.rows.iter().filter(|r| !same(r)).count() >= LIMIT
            || self
                .rows
                .iter()
                .filter(|r| !same(r) && r.owner == owner)
                .count()
                >= 4
            || self
                .rows
                .iter()
                .filter(|r| !same(r))
                .map(|r| r.bytes)
                .sum::<usize>()
                + bytes
                > 8192
        {
            return Err(Error::TooLarge);
        }
        self.rows.retain(|r| !same(r));
        self.rate.insert(owner, (start, count + 1));
        self.last = token;
        self.rows.push(Row {
            owner,
            value,
            expires,
            bytes,
        });
        Ok(token)
    }
    pub fn withdraw(&mut self, i: Instance, key: u32) -> bool {
        let old = self.rows.len();
        self.rows
            .retain(|r| r.owner != i || r.value.notice.key != key);
        old != self.rows.len()
    }
    fn archive(&mut self, index: usize) {
        let row = self.rows.remove(index);
        if self.history.len() == HISTORY {
            self.history.pop_front();
        }
        self.history.push_back(row);
    }
    pub fn expire(&mut self, now: u64) {
        while let Some(i) = self.rows.iter().position(|r| r.expires <= now) {
            self.archive(i);
        }
    }
    pub fn deadline(&self) -> u64 {
        self.rows
            .iter()
            .map(|r| r.expires)
            .min()
            .unwrap_or(u64::MAX)
    }
    pub fn preview(&mut self, now: u64) -> Option<&Preview> {
        self.expire(now);
        if self.quiet || self.protected {
            return None;
        }
        self.rows.last().map(|r| &r.value)
    }
    pub fn dismiss(&mut self, token: u64, now: u64) -> bool {
        if self.preview(now).is_none_or(|p| p.token != token) {
            return false;
        }
        self.archive(self.rows.len() - 1);
        true
    }
    pub fn action(&mut self, token: u64, now: u64) -> Option<(Instance, String)> {
        let preview = self.preview(now)?;
        if preview.token != token {
            return None;
        }
        let name = preview.notice.action.clone()?;
        Some((self.rows.last()?.owner, name))
    }
    pub fn history(&self, i: Instance) -> impl Iterator<Item = &Notice> {
        self.history
            .iter()
            .filter(move |r| r.owner == i)
            .map(|r| &r.value.notice)
    }
    pub fn retire(&mut self, i: Instance) {
        self.rate.remove(&i);
        self.rows.retain(|r| r.owner != i);
        self.history.retain(|r| r.owner != i);
    }
    pub fn logout(&mut self) {
        *self = Self::new(0);
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    fn owner(serial: u64) -> Instance {
        Instance {
            session: 33,
            serial,
        }
    }
    fn item(key: u32) -> Notice {
        Notice {
            key,
            title: "Copy".into(),
            detail: "Copying…".into(),
            progress: Some(5),
            seconds: 3,
            action: Some("open".into()),
        }
    }
    #[test]
    fn identity_replacement_quiet_expiry_and_logout_are_scoped() {
        let mut m = Inbox::new(33);
        assert!(
            m.post(
                Instance {
                    session: 34,
                    serial: 1
                },
                "A",
                item(1),
                0
            )
            .is_err()
        );
        let one = m.post(owner(1), "A", item(1), 0).unwrap();
        let two = m.post(owner(2), "B", item(1), 1).unwrap();
        assert_eq!(m.preview(2).unwrap().token, two);
        let mut updated = item(1);
        updated.progress = Some(100);
        let three = m.post(owner(1), "A", updated, 4).unwrap();
        assert!(m.action(one, 5).is_none());
        assert_eq!(m.preview(5).unwrap().notice.progress, Some(100));
        m.quiet(true);
        assert_eq!(m.preview(6), None);
        assert!(m.action(three, 6).is_none());
        m.quiet(false);
        m.protect(true);
        assert!(m.preview(6).is_none());
        m.protect(false);
        assert_eq!(m.action(three, 7), Some((owner(1), "open".into())));
        assert!(m.dismiss(three, 7));
        assert!(m.action(three, 7).is_none());
        assert!(!m.withdraw(owner(1), 1));
        assert_eq!(m.preview(3_000_000_001), None);
        assert_eq!(m.history(owner(2)).count(), 1);
        m.retire(owner(2));
        assert_eq!(m.history(owner(2)).count(), 0);
        m.logout();
        assert_eq!(m.history(owner(1)).count(), 0);
        assert!(m.post(owner(1), "A", item(2), 10).is_err());
    }
    #[test]
    fn queue_and_rate_limits_preserve_the_last_accepted_progress() {
        let mut m = Inbox::new(33);
        for k in 1..=4 {
            m.post(owner(1), "A", item(k), 0).unwrap();
        }
        let last = m.preview(0).cloned();
        assert!(m.post(owner(1), "A", item(5), 0).is_err());
        assert_eq!(m.preview(0).cloned(), last);
        for _ in 0..4 {
            m.post(owner(1), "A", item(4), 0).unwrap();
        }
        let last = m.preview(0).cloned();
        assert!(m.post(owner(1), "A", item(4), 0).is_err());
        assert_eq!(m.preview(0).cloned(), last);
        assert!(m.post(owner(1), "A", item(4), 1_000_000_001).is_ok());
    }
}
