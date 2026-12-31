//! `HashMap` and `HashSet` for the compiler, and a table that can take back what was put in.
//!
//! The tables of the standard library of Rust are safe against keys that somebody picks to
//! make them slow, and pay for it on every lookup. The keys here are names and places in
//! the program itself, so a simple hash does.

use std::hash::{BuildHasherDefault, Hasher};

pub type HashMap<K, V> = std::collections::HashMap<K, V, BuildHasherDefault<FastHasher>>;
pub type HashSet<K> = std::collections::HashSet<K, BuildHasherDefault<FastHasher>>;

/// Multiplies and adds, like the hash of the Rust compiler (`rustc-hash`).
#[derive(Clone, Copy, Default)]
pub struct FastHasher(u64);

impl FastHasher {
    fn add(&mut self, x: u64) {
        self.0 = (self.0.rotate_left(5) ^ x).wrapping_mul(0xf135_7aea_2e62_a9c5);
    }
}

impl Hasher for FastHasher {
    fn write(&mut self, bytes: &[u8]) {
        let mut parts = bytes.chunks_exact(8);
        for p in &mut parts {
            self.add(u64::from_le_bytes(p.try_into().unwrap()));
        }
        let rest = parts.remainder();
        if !rest.is_empty() {
            let mut last = [0; 8];
            last[..rest.len()].copy_from_slice(rest);
            self.add(u64::from_le_bytes(last));
        }
    }

    fn write_u8(&mut self, x: u8) {
        self.add(x as u64);
    }

    fn write_u32(&mut self, x: u32) {
        self.add(x as u64);
    }

    fn write_u64(&mut self, x: u64) {
        self.add(x);
    }

    fn write_usize(&mut self, x: usize) {
        self.add(x as u64);
    }

    fn finish(&self) -> u64 {
        // The good bits are at the top, a table looks at the lowest ones first.
        self.0.rotate_left(26)
    }
}

/// A place in the program: where it starts and ends.
pub type Place = (usize, usize);

/// What the checker finds out about places. To see the type of an expression, the checker
/// checks it on trial and takes back everything it noted (`mark`, `undo`); copying the whole
/// table for it would cost more the longer the program is.
pub struct Noted<V> {
    map: HashMap<Place, V>,
    /// What was there before each change, while a mark is open.
    before: Vec<(Place, Option<V>)>,
    open: usize,
}

/// See `Noted::mark`.
#[must_use]
pub struct Mark(usize);

impl<V> Default for Noted<V> {
    fn default() -> Self {
        Noted { map: HashMap::default(), before: Vec::new(), open: 0 }
    }
}

impl<V> std::ops::Deref for Noted<V> {
    type Target = HashMap<Place, V>;

    fn deref(&self) -> &HashMap<Place, V> {
        &self.map
    }
}

impl<V: Clone> Noted<V> {
    pub fn insert(&mut self, at: Place, v: V) {
        let old = self.map.insert(at, v);
        if self.open > 0 {
            self.before.push((at, old));
        }
    }

    /// From here on the changes can be taken back. Every mark ends with `undo` or `keep`,
    /// the last one first.
    pub fn mark(&mut self) -> Mark {
        self.open += 1;
        Mark(self.before.len())
    }

    /// Takes back every change since the mark.
    pub fn undo(&mut self, mark: Mark) {
        while self.before.len() > mark.0 {
            let (at, old) = self.before.pop().unwrap();
            match old {
                Some(v) => self.map.insert(at, v),
                None => self.map.remove(&at),
            };
        }
        self.open -= 1;
    }

    /// Leaves the changes since the mark (an earlier mark can still take them back).
    pub fn keep(&mut self, mark: Mark) {
        let Mark(_) = mark;
        self.open -= 1;
        if self.open == 0 {
            self.before.clear();
        }
    }

    pub fn into_map(self) -> HashMap<Place, V> {
        self.map
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_mark_inside_a_mark_takes_back_only_its_changes() {
        let mut t: Noted<i32> = Noted::default();
        t.insert((0, 1), 1);
        let outer = t.mark();
        t.insert((0, 1), 2);
        let inner = t.mark();
        t.insert((0, 1), 3);
        t.insert((5, 6), 4);
        t.undo(inner);
        assert_eq!((t.get(&(0, 1)), t.get(&(5, 6))), (Some(&2), None));
        let kept = t.mark();
        t.insert((5, 6), 7);
        t.keep(kept);
        assert_eq!(t.get(&(5, 6)), Some(&7));
        t.undo(outer);
        assert_eq!((t.get(&(0, 1)), t.len()), (Some(&1), 1));
    }
}
