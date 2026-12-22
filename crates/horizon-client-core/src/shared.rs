//! Tables that several games of one process share: the players of a headless process
//! (`HORIZON_BOTS`, `horizon_client::seats`) each run a game of their own over the same resources
//! and usually the same server's registries. A table is kept only while some game holds it, so
//! one player's process holds exactly what it did.
use std::ops::{Deref, DerefMut};
use std::sync::{Arc, Mutex, PoisonError, Weak};

/// Tables built from a key, one per key while any game holds it.
pub struct SharedTables<K, V>(Mutex<Vec<(K, Weak<V>)>>);

impl<K: Clone + PartialEq, V> SharedTables<K, V> {
    pub const fn new() -> Self {
        Self(Mutex::new(Vec::new()))
    }

    /// The table of `key`, from `build` when no game holds one. Games that ask for it together
    /// wait for the first to build it. The key must name everything `build` reads.
    pub fn get<E>(&self, key: &K, build: impl FnOnce() -> Result<V, E>) -> Result<Arc<V>, E> {
        let mut tables = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        tables.retain(|(_, table)| table.strong_count() > 0);
        if let Some(table) = tables
            .iter()
            .find(|(k, _)| k == key)
            .and_then(|(_, table)| table.upgrade())
        {
            return Ok(table);
        }
        let table = Arc::new(build()?);
        tables.push((key.clone(), Arc::downgrade(&table)));
        Ok(table)
    }
}

impl<K: Clone + PartialEq, V> Default for SharedTables<K, V> {
    fn default() -> Self {
        Self::new()
    }
}

/// Values that arrive built (a server's registries), one copy of each while any game holds it.
pub struct Interned<V>(Mutex<Vec<Weak<V>>>);

impl<V: PartialEq> Interned<V> {
    pub const fn new() -> Self {
        Self(Mutex::new(Vec::new()))
    }

    /// The copy equal to `value` that a game already holds, else `value` itself.
    pub fn intern(&self, value: Arc<V>) -> Arc<V> {
        let mut values = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        values.retain(|held| held.strong_count() > 0);
        if let Some(held) = values
            .iter()
            .filter_map(Weak::upgrade)
            .find(|held| Arc::ptr_eq(held, &value) || **held == *value)
        {
            return held;
        }
        values.push(Arc::downgrade(&value));
        value
    }
}

impl<V: PartialEq> Default for Interned<V> {
    fn default() -> Self {
        Self::new()
    }
}

/// A value whose clones share it until one is edited, which first copies it for itself.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Shared<T>(Arc<T>);

impl<T> From<T> for Shared<T> {
    fn from(value: T) -> Self {
        Self(Arc::new(value))
    }
}

impl<T> From<Arc<T>> for Shared<T> {
    fn from(value: Arc<T>) -> Self {
        Self(value)
    }
}

impl<T> Deref for Shared<T> {
    type Target = T;
    fn deref(&self) -> &T {
        &self.0
    }
}

impl<T: Clone> DerefMut for Shared<T> {
    fn deref_mut(&mut self) -> &mut T {
        Arc::make_mut(&mut self.0)
    }
}

/// Which `Arc` a table was derived from, not what it holds: the table's key. It keeps the
/// allocation but not the value, so the address is not another's while the key lives.
pub struct Same<T>(Weak<T>);

impl<T> Same<T> {
    pub fn of(value: &Arc<T>) -> Self {
        Self(Arc::downgrade(value))
    }
}

impl<T> Clone for Same<T> {
    fn clone(&self) -> Self {
        Self(Weak::clone(&self.0))
    }
}

impl<T> PartialEq for Same<T> {
    fn eq(&self, other: &Self) -> bool {
        Weak::ptr_eq(&self.0, &other.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_table_is_built_once_per_key_while_it_is_held() {
        let tables = SharedTables::<u8, u32>::new();
        let get = |key: u8, value: u32| tables.get(&key, || Ok::<_, ()>(value)).unwrap();
        let first = get(1, 10);
        assert!(Arc::ptr_eq(&first, &get(1, 11)));
        assert_eq!(*get(2, 20), 20);
        assert_eq!(tables.get(&3, || Err("no")), Err("no"));
        drop(first);
        assert_eq!(*get(1, 12), 12, "nobody held it: read again");
    }

    #[test]
    fn equal_values_become_one_and_an_edit_stays_with_its_owner() {
        let values = Interned::<Vec<i32>>::new();
        let a = values.intern(Arc::new(vec![1, 2]));
        let mut b = values.intern(Arc::new(vec![1, 2]));
        assert!(Arc::ptr_eq(&a, &b));
        assert!(!Arc::ptr_eq(&a, &values.intern(Arc::new(vec![1, 3]))));
        Arc::make_mut(&mut b).push(3);
        assert_eq!(*a, [1, 2]);
    }
}
