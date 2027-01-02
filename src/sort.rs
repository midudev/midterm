//! Sorting without monomorphizing the sort algorithm at every call site.
//!
//! Standard library `sort*` methods are generic over both the element type and closure, so each
//! call leaves its own copy of the algorithm in the binary (3–6 KB each; across 23 calls, 120 KB).
//! Here we always sort a `Vec<usize>` of indices via a `dyn` comparator and then permute the
//! elements into place, keeping a single copy of the sort code. It is slightly slower, but only
//! used for UI lists. `clippy.toml` disallows the standard library sort methods.
//!
//! All functions are stable: equal elements keep their original relative order.

use std::cmp::Ordering;

/// Sorts using `cmp`.
pub fn by<T>(v: &mut [T], mut cmp: impl FnMut(&T, &T) -> Ordering) {
    let idx = order(v.len(), &mut |a, b| cmp(&v[a], &v[b]));
    place(v, idx);
}

/// Sorts by the key returned by `key`, recomputed on every comparison.
pub fn by_key<T, K: Ord>(v: &mut [T], mut key: impl FnMut(&T) -> K) {
    by(v, |a, b| key(a).cmp(&key(b)));
}

/// Sorts by the key returned by `key`, computed once per element (for expensive keys like
/// `to_lowercase`).
pub fn by_cached_key<T, K: Ord>(v: &mut [T], key: impl FnMut(&T) -> K) {
    let keys: Vec<K> = v.iter().map(key).collect();
    let idx = order(v.len(), &mut |a, b| keys[a].cmp(&keys[b]));
    place(v, idx);
}

/// Sorts in ascending order.
pub fn ascending<T: Ord>(v: &mut [T]) {
    by(v, T::cmp);
}

/// Computes the sorted permutation of `0..len` according to `cmp`: `idx[k]` is the element that
/// belongs at position `k`. This is the single instantiation of the sort algorithm; without
/// `inline(never)`, LTO could duplicate it across call sites.
#[inline(never)]
fn order(len: usize, cmp: &mut dyn FnMut(usize, usize) -> Ordering) -> Vec<usize> {
    let mut idx: Vec<usize> = (0..len).collect();
    #[allow(clippy::disallowed_methods)]
    idx.sort_by(|&a, &b| cmp(a, b));
    idx
}

/// Permutes `v` in place according to `idx` using swaps, without cloning elements.
fn place<T>(v: &mut [T], mut idx: Vec<usize>) {
    for start in 0..v.len() {
        // Follow the cycle starting at `start`, swapping each element into place and marking
        // settled indices as self-pointing.
        let mut cur = start;
        loop {
            let src = idx[cur];
            idx[cur] = cur;
            if src == start {
                break;
            }
            v.swap(cur, src);
            cur = src;
        }
    }
}

#[cfg(test)]
#[allow(clippy::disallowed_methods, clippy::unnecessary_sort_by)]
mod tests {
    use super::*;

    /// Pseudorandom numbers with many duplicates to test stability.
    fn data(n: usize, seed: u64) -> Vec<(u8, usize)> {
        let mut x = seed;
        (0..n)
            .map(|i| {
                x ^= x << 13;
                x ^= x >> 7;
                x ^= x << 17;
                ((x % 16) as u8, i)
            })
            .collect()
    }

    #[test]
    fn same_as_std_and_stable() {
        for (n, seed) in [(0, 1), (1, 2), (2, 3), (7, 4), (100, 5), (1000, 6)] {
            let mut ours = data(n, seed);
            let mut std = ours.clone();
            by_key(&mut ours, |p| p.0);
            std.sort_by_key(|p| p.0);
            assert_eq!(ours, std, "n = {n}");

            let mut ours = data(n, seed);
            let mut std = ours.clone();
            by(&mut ours, |a, b| b.0.cmp(&a.0));
            std.sort_by(|a, b| b.0.cmp(&a.0));
            assert_eq!(ours, std, "n = {n}");

            let mut ours = data(n, seed);
            let mut std = ours.clone();
            by_cached_key(&mut ours, |p| p.0);
            std.sort_by_cached_key(|p| p.0);
            assert_eq!(ours, std, "n = {n}");

            let mut ours = data(n, seed);
            let mut std = ours.clone();
            ascending(&mut ours);
            std.sort();
            assert_eq!(ours, std, "n = {n}");
        }
    }

    #[test]
    fn moves_owned_values() {
        let mut v: Vec<String> = ["pera", "Manzana", "kiwi", "banana"].map(String::from).to_vec();
        by_cached_key(&mut v, |s| s.to_lowercase());
        assert_eq!(v, ["banana", "kiwi", "Manzana", "pera"]);
    }
}
