//! Storage of shell arrays.
//!
//! Important decision (#3202): the cost of touching one element must not
//! grow with the array, or a loop over it is quadratic. So indexed arrays are
//! ordered (`a+=(x)`, `${a[-1]}` need the highest index), both kinds know
//! their byte count (each write is charged against the budget), and the
//! contents are shared until written: `local a` over a big global, or a
//! `$(...)` that calls a function and so updates `FUNCNAME`, copies no
//! elements.

use std::borrow::Borrow;
use std::collections::{BTreeMap, HashMap};
use std::hash::Hash;
use std::ops::Deref;
use std::sync::Arc;

macro_rules! shared_array {
    ($(#[$doc:meta])* $name:ident, $map:ident, $key:ty, |$k:ident| $key_len:expr) => {
        $(#[$doc])*
        #[derive(Clone, Debug, Default, PartialEq, Eq)]
        pub(crate) struct $name {
            items: Arc<$map<$key, String>>,
            bytes: usize,
        }

        impl $name {
            /// Bytes charged for the contents.
            pub(crate) fn bytes(&self) -> usize {
                self.bytes
            }

            pub(crate) fn insert(&mut self, key: $key, value: String) -> Option<String> {
                let $k = &key;
                let key_len = $key_len;
                self.bytes += key_len + value.len();
                let old = Arc::make_mut(&mut self.items).insert(key, value);
                if let Some(old) = &old {
                    self.bytes -= key_len + old.len();
                }
                old
            }

            /// The elements as the public snapshot types hold them.
            pub(crate) fn to_map(&self) -> HashMap<$key, String> {
                self.iter().map(|(k, v)| (k.clone(), v.clone())).collect()
            }
        }

        impl Deref for $name {
            type Target = $map<$key, String>;
            fn deref(&self) -> &Self::Target {
                &self.items
            }
        }

        impl FromIterator<($key, String)> for $name {
            fn from_iter<I: IntoIterator<Item = ($key, String)>>(iter: I) -> Self {
                let items: $map<$key, String> = iter.into_iter().collect();
                Self {
                    bytes: items.iter().map(|($k, v)| $key_len + v.len()).sum(),
                    items: Arc::new(items),
                }
            }
        }

        impl From<HashMap<$key, String>> for $name {
            fn from(map: HashMap<$key, String>) -> Self {
                map.into_iter().collect()
            }
        }
    };
}

shared_array!(
    /// `a=(x y)`: elements by index, in order.
    IndexedArray,
    BTreeMap,
    usize,
    |_k| 0
);
shared_array!(
    /// `declare -A m`. Keys are script-controlled text, so they count too.
    AssocArray,
    HashMap,
    String,
    |k| k.len()
);

impl IndexedArray {
    pub(crate) fn remove(&mut self, key: &usize) -> Option<String> {
        let old = Arc::make_mut(&mut self.items).remove(key)?;
        self.bytes -= old.len();
        Some(old)
    }

    /// One past the highest index: where `a+=(x)` writes and what a negative
    /// subscript counts back from.
    pub(crate) fn next_index(&self) -> usize {
        self.last_key_value()
            .map_or(0, |(index, _)| index.saturating_add(1))
    }
}

impl AssocArray {
    pub(crate) fn remove<Q>(&mut self, key: &Q) -> Option<String>
    where
        String: Borrow<Q>,
        Q: Hash + Eq + ?Sized,
    {
        let (key, old) = Arc::make_mut(&mut self.items).remove_entry(key)?;
        self.bytes -= key.len() + old.len();
        Some(old)
    }
}

/// Public snapshot types keep plain maps.
pub(crate) fn plain_indexed(
    arrays: &HashMap<String, IndexedArray>,
) -> HashMap<String, HashMap<usize, String>> {
    arrays
        .iter()
        .map(|(n, a)| (n.clone(), a.to_map()))
        .collect()
}

pub(crate) fn plain_assoc(
    arrays: &HashMap<String, AssocArray>,
) -> HashMap<String, HashMap<String, String>> {
    arrays
        .iter()
        .map(|(n, a)| (n.clone(), a.to_map()))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bytes_follow_every_write() {
        let mut a = IndexedArray::default();
        a.insert(3, "abc".into());
        a.insert(3, "z".into());
        a.insert(9, "xy".into());
        assert_eq!((a.bytes(), a.next_index()), (3, 10));
        a.remove(&9);
        assert_eq!((a.bytes(), a.next_index()), (1, 4));

        let mut m = AssocArray::default();
        m.insert("key".into(), "abc".into());
        m.insert("key".into(), "z".into());
        assert_eq!(m.bytes(), 4);
        m.remove("key");
        assert_eq!(m.bytes(), 0);
    }

    #[test]
    fn a_copy_shares_until_written() {
        let a: IndexedArray = [(0, "x".to_string())].into_iter().collect();
        let mut b = a.clone();
        assert!(Arc::ptr_eq(&a.items, &b.items));
        b.insert(1, "y".into());
        assert_eq!((a.len(), b.len()), (1, 2));
    }
}
