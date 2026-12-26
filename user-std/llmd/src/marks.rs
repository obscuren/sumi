//! What a client gets in place of a server's address, to notice that it is another one.

use std::collections::hash_map::RandomState;
use std::hash::BuildHasher;

use crate::models::Entry;

/// Gives each model its [`mark`](sumi_proto::llm::Model::mark): a hash, with a key that nobody else
/// has, of all that decides where a question goes.
///
/// A client could try addresses until the hash fits, so there is a key. It is drawn from the
/// kernel's generator when the service starts, and with it all marks are other ones after that. That
/// costs a person one more look at where the question goes. In return nothing has to be kept: the
/// same entry has the same mark, however often the file was written or was gone.
#[derive(Default)]
pub struct Marks {
    /// `std`'s keyed hash, which is made for keys that must not be found out.
    key: RandomState,
}

impl Marks {
    /// The mark of `entry`. Its place is not in it: that is compared by its words.
    #[must_use]
    pub fn of(&self, entry: &Entry) -> u64 {
        // By name, so that a new field has to be thought about.
        let Entry {
            name,
            address,
            list,
            model,
            place: _,
            here: _,
            // How it answers, and not where the question goes.
            settings: _,
            tools: _,
            called: _,
        } = entry;
        // 0 stands for no mark.
        self.key.hash_one((name, address, list, model)).max(1)
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;
    use std::hash::{DefaultHasher, Hash, Hasher};

    use super::*;
    use crate::models::{Found, List};

    /// The models `a` and `b`, which differ only in their names.
    fn two(address: &str) -> [Entry; 2] {
        let entry = |name: &str| {
            format!(
                "[model.{name}]\nkind = \"chat-completions\"\naddress = \"{address}\"\n\
                 model = \"m\"\nplace = \"Office\"\n"
            )
        };
        let list = List::parse(&(entry("a") + &entry("b"))).unwrap();
        ["a", "b"].map(|name| match list.find(name) {
            Found::Good(entry) => entry.clone(),
            other => panic!("{other:?}"),
        })
    }

    /// Who knows the address, or tries every one there is, learns nothing from the mark: it has a
    /// key. Nor does it show that two models have one server.
    #[test]
    fn the_mark_says_nothing_of_the_address() {
        let [a, b] = two("https://a.test/v1");
        let marks: Vec<Marks> = (0..1000).map(|_| Marks::default()).collect();
        let its: HashSet<u64> = marks.iter().map(|marks| marks.of(&a)).collect();
        assert_eq!(its.len(), marks.len(), "another service has another mark");
        assert!(marks.iter().all(|marks| marks.of(&a) != marks.of(&b)));

        // What anybody can compute.
        let mut open = DefaultHasher::new();
        (&a.name, &a.address, &a.list, &a.model).hash(&mut open);
        assert!(!its.contains(&open.finish()));

        // An address that is nearly the same has a mark that is not. Of 64 bits about 32 differ.
        let [near, _] = two("https://b.test/v1");
        let differ = |marks: &Marks| (marks.of(&a) ^ marks.of(&near)).count_ones();
        let mean = marks.iter().map(differ).sum::<u32>() / marks.len() as u32;
        assert!((30..=34).contains(&mean), "{mean}");
    }

    #[test]
    fn a_model_keeps_its_mark() {
        let marks = Marks::default();
        let [a, _] = two("https://a.test/v1");
        let [again, _] = two("https://a.test/v1");
        assert_eq!(marks.of(&a), marks.of(&again));
        // The place is compared by its words, and `here` follows from the address.
        let moved = Entry {
            place: "Elsewhere".into(),
            ..again
        };
        assert_eq!(marks.of(&a), marks.of(&moved));
    }
}
