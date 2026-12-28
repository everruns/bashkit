//! Slice sorting that shares one copy of the standard sort.
//!
//! Decision: `slice::sort*` compiles a whole driftsort or ipnsort for every
//! element type and comparator. That was 5% of the browser package's code, much
//! of it for lists of a few names. These methods
//! sort a list of positions instead, so the sort is compiled once and a call
//! site adds only its comparison. The price is a dynamic call per comparison
//! and one position per element. Listing 900 array keys took 25% longer, so code
//! on the path of script data (arrays, globs, `sort`, `ls`, `find`, jq) keeps the
//! standard methods.

use std::cmp::Ordering;

/// Stable sorts for slices whose sorting speed does not matter.
pub(crate) trait SharedSort<T> {
    /// As `slice::sort_by`.
    fn shared_sort_by(&mut self, compare: impl FnMut(&T, &T) -> Ordering);

    /// As `slice::sort_by_key`.
    fn shared_sort_by_key<K: Ord>(&mut self, mut key: impl FnMut(&T) -> K) {
        self.shared_sort_by(|a, b| key(a).cmp(&key(b)));
    }

    /// As `slice::sort`.
    fn shared_sort(&mut self)
    where
        T: Ord,
    {
        self.shared_sort_by(T::cmp);
    }
}

impl<T> SharedSort<T> for [T] {
    fn shared_sort_by(&mut self, mut compare: impl FnMut(&T, &T) -> Ordering) {
        if self.len() < 2 {
            return;
        }
        let mut order = sorted_positions(self.len(), &mut |a, b| compare(&self[a], &self[b]));
        apply_order(&mut order, &mut |a, b| self.swap(a, b));
    }
}

/// The positions `0..len` in sorted order.
#[inline(never)]
fn sorted_positions(len: usize, compare: &mut dyn FnMut(usize, usize) -> Ordering) -> Vec<usize> {
    let mut order: Vec<usize> = (0..len).collect();
    order.sort_by(|a, b| compare(*a, *b));
    order
}

/// Moves element `order[i]` to position `i` for every `i`, by swaps along each
/// cycle. Leaves `order` as the identity.
#[inline(never)]
fn apply_order(order: &mut [usize], swap: &mut dyn FnMut(usize, usize)) {
    for start in 0..order.len() {
        let mut to = start;
        loop {
            let from = std::mem::replace(&mut order[to], to);
            if from == start {
                break;
            }
            swap(to, from);
            to = from;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    proptest! {
        #[test]
        fn agrees_with_the_standard_stable_sort(keys in prop::collection::vec(0u8..12, 0..300)) {
            // The position makes equal keys distinguishable, so this also
            // checks stability.
            let items: Vec<(u8, usize)> = keys.into_iter().zip(0..).collect();
            let mut expected = items.clone();
            expected.sort_by_key(|item| item.0);
            let mut by_key = items.clone();
            by_key.shared_sort_by_key(|item| item.0);
            prop_assert_eq!(&by_key, &expected);

            expected.sort_by_key(|item| std::cmp::Reverse(item.0));
            by_key.shared_sort_by(|a, b| b.0.cmp(&a.0));
            prop_assert_eq!(&by_key, &expected);

            let mut names: Vec<String> = items.iter().map(|item| item.0.to_string()).collect();
            let mut expected = names.clone();
            expected.sort();
            names.shared_sort();
            prop_assert_eq!(names, expected);
        }
    }

    #[test]
    fn a_panic_in_the_comparison_keeps_every_element() {
        let mut items: Vec<String> = (0..50).rev().map(|n| n.to_string()).collect();
        let before = items.clone();
        let mut calls = 0;
        let caught = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            items.shared_sort_by(|a, b| {
                calls += 1;
                assert!(calls < 20, "stop");
                a.cmp(b)
            });
        }));
        assert!(caught.is_err());
        assert_eq!(items, before);
    }
}
