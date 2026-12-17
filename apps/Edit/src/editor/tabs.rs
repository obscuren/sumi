//! One strip per window. Keys come from the document owner. Removing a
//! view never discards a buffer or decides whether a dirty document may close.
pub struct Tabs<K> {
    keys: Vec<K>,
    stable: Vec<u64>,
    next: u64,
    active: Option<K>,
}

impl<K> Default for Tabs<K> {
    fn default() -> Self {
        Self {
            keys: Vec::new(),
            next: 1,
            stable: Vec::new(),
            active: None,
        }
    }
}

impl<K: Eq + Clone> Tabs<K> {
    pub fn keys(&self) -> &[K] {
        &self.keys
    }
    pub fn key(&self, index: usize) -> u64 {
        self.stable[index]
    }
    pub fn active(&self) -> Option<&K> {
        self.active.as_ref()
    }
    pub fn open(&mut self, key: K) {
        if !self.keys.contains(&key) {
            self.keys.push(key.clone());
            self.stable.push(self.next);
            self.next += 1;
        }
        self.active = Some(key);
    }
    pub fn reorder(&mut self, key: &K, index: usize) -> bool {
        if index >= self.keys.len() {
            return false;
        }
        let Some(old) = self.keys.iter().position(|k| k == key) else {
            return false;
        };
        let token = self.stable.remove(old);
        self.stable.insert(index, token);
        let moved = self.keys.remove(old);
        self.keys.insert(index, moved);
        true
    }
    /// Call only after the owner has approved the close.
    pub fn detach(&mut self, key: &K) -> bool {
        let Some(i) = self.keys.iter().position(|k| k == key) else {
            return false;
        };
        self.keys.remove(i);
        self.stable.remove(i);
        if self.active.as_ref() == Some(key) {
            self.active = self.keys.get(i).or_else(|| self.keys.last()).cloned();
        }
        true
    }
}
