//! Generic `Arena<Id, T>` with deterministic insertion-order iteration.
//!
//! Insertion order is the determinism anchor for the printer (design-doc
//! §45): the arena never reorders, never hashes. The printer walks every
//! arena in `iter()` order and renders indices as the arena-local
//! numbering a reader sees in the output.

use std::marker::PhantomData;
use std::ops::{Index, IndexMut};

pub trait ArenaId: Copy + std::fmt::Debug + Eq + std::hash::Hash + Ord {
    fn from_index(index: u32) -> Self;
    fn index(self) -> u32;
    fn kind() -> &'static str;
}

#[derive(Debug, Clone)]
pub struct Arena<Id: ArenaId, T> {
    items: Vec<T>,
    _phantom: PhantomData<fn(Id)>,
}

impl<Id: ArenaId, T> Default for Arena<Id, T> {
    fn default() -> Self {
        Self::new()
    }
}

impl<Id: ArenaId, T> Arena<Id, T> {
    pub fn new() -> Self {
        Self {
            items: Vec::new(),
            _phantom: PhantomData,
        }
    }

    pub fn alloc(&mut self, item: T) -> Id {
        let index = self.items.len();
        assert!(
            index <= u32::MAX as usize,
            "arena {} overflowed u32",
            Id::kind()
        );
        self.items.push(item);
        Id::from_index(index as u32)
    }

    pub fn len(&self) -> usize {
        self.items.len()
    }

    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    pub fn get(&self, id: Id) -> Option<&T> {
        self.items.get(id.index() as usize)
    }

    pub fn get_mut(&mut self, id: Id) -> Option<&mut T> {
        self.items.get_mut(id.index() as usize)
    }

    /// True when the ID points to an existing entry in this arena.
    pub fn contains(&self, id: Id) -> bool {
        (id.index() as usize) < self.items.len()
    }

    /// Deterministic iteration: insertion order, `(Id, &T)` pairs.
    pub fn iter(&self) -> impl Iterator<Item = (Id, &T)> {
        self.items
            .iter()
            .enumerate()
            .map(|(i, v)| (Id::from_index(i as u32), v))
    }

    /// Same as `iter`, mutably.
    pub fn iter_mut(&mut self) -> impl Iterator<Item = (Id, &mut T)> {
        self.items
            .iter_mut()
            .enumerate()
            .map(|(i, v)| (Id::from_index(i as u32), v))
    }

    /// Iterate IDs only (deterministic).
    pub fn ids(&self) -> impl Iterator<Item = Id> + '_ {
        (0..self.items.len() as u32).map(Id::from_index)
    }
}

impl<Id: ArenaId, T> Index<Id> for Arena<Id, T> {
    type Output = T;
    fn index(&self, id: Id) -> &T {
        &self.items[id.index() as usize]
    }
}

impl<Id: ArenaId, T> IndexMut<Id> for Arena<Id, T> {
    fn index_mut(&mut self, id: Id) -> &mut T {
        &mut self.items[id.index() as usize]
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ids::TypeId;

    #[test]
    fn alloc_returns_sequential_ids() {
        let mut arena: Arena<TypeId, &'static str> = Arena::new();
        let a = arena.alloc("a");
        let b = arena.alloc("b");
        let c = arena.alloc("c");
        assert_eq!(a.index(), 0);
        assert_eq!(b.index(), 1);
        assert_eq!(c.index(), 2);
    }

    #[test]
    fn iter_is_insertion_order() {
        let mut arena: Arena<TypeId, i32> = Arena::new();
        for v in [10, 20, 30, 40] {
            arena.alloc(v);
        }
        let got: Vec<i32> = arena.iter().map(|(_, v)| *v).collect();
        assert_eq!(got, vec![10, 20, 30, 40]);
    }

    #[test]
    fn index_and_get_agree() {
        let mut arena: Arena<TypeId, &'static str> = Arena::new();
        let id = arena.alloc("x");
        assert_eq!(arena[id], "x");
        assert_eq!(arena.get(id), Some(&"x"));
        assert!(arena.contains(id));
    }

    #[test]
    fn get_returns_none_for_out_of_bounds() {
        let arena: Arena<TypeId, &'static str> = Arena::new();
        let bogus = TypeId::from_index(99);
        assert!(arena.get(bogus).is_none());
        assert!(!arena.contains(bogus));
    }
}
