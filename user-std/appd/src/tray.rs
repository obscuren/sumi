//! A host may be replaced at any time. Item tokens never name a
//! different entry, even after an application replaces an existing key.
use sumi_exchange::{
    Error, Result,
    tray::{COUNT, Item},
};
use sumi_proto::app::Instance;
#[derive(Default)]
pub struct Tray {
    last: u64,
    items: Vec<(Instance, u64, Item)>,
}
impl Tray {
    pub fn post(&mut self, owner: Instance, item: Item) -> Result<u64> {
        if owner.session == 0 || owner.serial == 0 || !item.valid() {
            return Err(Error::Invalid);
        }
        let slot = self
            .items
            .iter()
            .position(|(i, _, v)| *i == owner && v.key == item.key);
        if slot.is_none()
            && (self.items.len() >= COUNT
                || self.items.iter().filter(|(i, _, _)| *i == owner).count() >= 2)
        {
            return Err(Error::TooLarge);
        }
        self.last = self.last.checked_add(1).ok_or(Error::TooLarge)?;
        let row = (owner, self.last, item);
        if let Some(i) = slot {
            self.items[i] = row;
        } else {
            self.items.push(row);
        }
        Ok(self.last)
    }
    pub fn can_stay<T>(&self, session: &crate::Session<T>, owner: Instance, key: u32) -> bool {
        use sumi_proto::app::Intent;
        let required = Intent::Reopen.bit() | Intent::Quit.bit();
        !session.locked
            && !session.ending.busy()
            && session.live.get(&owner).is_some_and(|r| {
                r.profile.background && r.handlers.is_some_and(|h| h & required == required)
            })
            && self
                .items
                .iter()
                .any(|(i, _, v)| *i == owner && v.key == key)
    }
    pub fn remove(&mut self, owner: Instance, key: u32) -> bool {
        let n = self.items.len();
        self.items
            .retain(|(i, _, item)| *i != owner || item.key != key);
        self.items.len() != n
    }
    pub fn retire(&mut self, owner: Instance) -> bool {
        let n = self.items.len();
        self.items.retain(|(i, _, _)| *i != owner);
        self.items.len() != n
    }
    pub fn snapshot(&self) -> Vec<(u64, Item)> {
        self.items
            .iter()
            .map(|(_, key, item)| (*key, item.clone()))
            .collect()
    }
    pub fn resolve(&self, key: u64) -> Option<Instance> {
        self.items
            .iter()
            .find(|(_, id, _)| *id == key)
            .map(|(i, _, _)| *i)
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    fn item(key: u32) -> Item {
        Item {
            key,
            label: format!("Tray {key}"),
            icon: [0; 12],
        }
    }
    #[test]
    fn replace_retire_and_host_rediscovery_never_retarget_a_click() {
        let mut t = Tray::default();
        let owner = Instance {
            session: 7,
            serial: 1,
        };
        let second = Instance {
            session: 7,
            serial: 2,
        };
        let old = t.post(owner, item(1)).unwrap();
        let b = t.post(second, item(1)).unwrap();
        assert_ne!(old, b);
        let new = t.post(owner, item(1)).unwrap();
        assert_eq!(t.resolve(old), None);
        assert_eq!(t.resolve(new), Some(owner));
        assert_eq!(t.snapshot().len(), 2);
        assert!(t.remove(owner, 1));
        assert_eq!(t.resolve(new), None);
        assert_eq!(t.resolve(b), Some(second));
        t.retire(second);
        assert!(t.snapshot().is_empty());
    }
    #[test]
    fn quotas_refuse_changes_atomically_and_allow_in_place_updates() {
        let mut t = Tray::default();
        for serial in 1..=3 {
            let owner = Instance { session: 7, serial };
            for k in 1..=2 {
                t.post(owner, item(k)).unwrap();
            }
            let before = t.snapshot();
            assert!(t.post(owner, item(3)).is_err());
            assert_eq!(before, t.snapshot());
        }
        assert!(
            t.post(
                Instance {
                    session: 7,
                    serial: 4
                },
                item(1)
            )
            .is_err()
        );
        assert!(
            t.post(
                Instance {
                    session: 7,
                    serial: 1
                },
                item(2)
            )
            .is_ok()
        );
    }
}
