// BASHKIT PATCH: bashkit-only module (not from upstream jaq-json).
//! `delpaths` as in jq: every path is about the value before the deletion.
//!
//! Decision: jaq deletes one path after the other (`f |= empty`), so each
//! path after the first meets a value that has changed: `del(.[0,1])` removed
//! the elements 0 and 2. Here the paths are sorted, those with the same first
//! key are handled together, and the keys to delete go in one step.
//! THREAT[TM-DOS-110]: the scratch lists are admitted by the meter, and the
//! recursion ends with the value's depth, not with the length of a path.

use super::{jqmsg, meter, num::PosUsize, skip_take, Error, Num, Rc, Val, ValX};
use core::mem::size_of;
use jaq_core::{path, Exn, ValT};
use std::vec::Vec;

type Path<'p> = &'p [Val];

fn compare(l: &Val, r: &Val) -> core::cmp::Ordering {
    meter::tick();
    l.cmp(r)
}

/// `value | delpaths(paths)`
pub(super) fn delete_paths<'a>(value: Val, paths: &Val) -> ValX<'a> {
    let Val::Arr(paths) = paths else {
        return Err(Error::str("Paths must be specified as an array").into());
    };
    meter::check(paths.len().saturating_mul(size_of::<Path<'_>>()))?;
    let mut sorted: Vec<Path<'_>> = Vec::with_capacity(paths.len());
    for path in paths.iter() {
        let Val::Arr(path) = path else {
            return Err(jqmsg::path_not_array(path).into());
        };
        sorted.push(path);
    }
    // As arrays compare: by the first key that differs, then by length.
    let by_keys = |l: &Path<'_>, r: &Path<'_>| {
        let keys = l.iter().zip(r.iter()).map(|(l, r)| compare(l, r));
        let mut differ = keys.filter(|order| order.is_ne());
        differ.next().unwrap_or_else(|| l.len().cmp(&r.len()))
    };
    sorted.sort_by(by_keys);
    delete_sorted(value, &sorted, 0)
}

/// Delete `paths`, which agree on their first `at` keys, from the value there.
fn delete_sorted<'a>(mut value: Val, mut paths: &[Path<'_>], at: usize) -> ValX<'a> {
    match paths.first() {
        None => return Ok(value),
        Some(path) if path.len() == at => return Ok(Val::Null),
        Some(_) => {}
    }
    let mut whole: Vec<&Val> = Vec::new();
    while let Some(first) = paths.first() {
        let key = &first[at];
        let same = paths.partition_point(|path| compare(&path[at], key).is_le());
        let (group, rest) = paths.split_at(same);
        paths = rest;
        if first.len() == at + 1 {
            if whole.len() == whole.capacity() {
                meter::check(whole.len().max(4).saturating_mul(2 * size_of::<&Val>()))?;
            }
            whole.push(key);
        } else if !matches!(value.clone().index_opt(key)?, None | Some(Val::Null)) {
            value = value.map_index(key, path::Opt::Essential, |child| {
                core::iter::once(delete_sorted(child, group, at + 1))
            })?;
        }
    }
    Ok(delete_keys(value, &whole)?)
}

/// Delete `keys`, which are sorted, from `value` in one step.
fn delete_keys(mut value: Val, keys: &[&Val]) -> Result<Val, Error> {
    match &mut value {
        _ if keys.is_empty() => {}
        Val::Null => {}
        Val::Arr(array) => {
            meter::check(keys.len().saturating_mul(size_of::<(usize, usize)>()))?;
            let mut ranges = Vec::with_capacity(keys.len());
            for key in keys {
                let (skip, take) = range(key, array.len())?;
                if take > 0 {
                    ranges.push((skip, skip + take));
                }
            }
            ranges.sort_unstable();
            if !ranges.is_empty() {
                Rc::make_mut(array).remove_ranges(&ranges);
            }
        }
        Val::Obj(object) => {
            if let Some(key) = keys.iter().find(|k| !matches!(k, Val::TStr(_) | Val::BStr(_))) {
                return Err(jqmsg::delete(key, &value));
            }
            if keys.iter().any(|key| object.contains_key(*key)) {
                Rc::make_mut(object).remove_keys(keys);
            }
        }
        _ => return Err(jqmsg::delete_from(&value)),
    }
    Ok(value)
}

/// The elements that `key` names in an array of `len`, as (first, count).
fn range(key: &Val, len: usize) -> Result<(usize, usize), Error> {
    match key {
        Val::Num(n) if n.as_f64().is_nan() => Ok((0, 0)),
        Val::Num(n) => {
            let index = jqmsg::trunc_int(n).as_pos_usize();
            let index = index.and_then(|i| i.wrap(len)).filter(|i| *i < len);
            Ok(index.map_or((0, 0), |i| (i, 1)))
        }
        Val::Obj(slice) => {
            let has = |name| slice.contains_key(&Val::utf8_str(name));
            let open = slice.len() == 1 && (has("start") || has("end"));
            // Outwards, as jq rounds the bounds of a slice.
            let bound = |name: &'static str, round: fn(f64) -> f64| match slice.get(&Val::utf8_str(name)) {
                Some(Val::Null) => Ok(None),
                // `path(.[1:])` leaves out the open end here, jq says null.
                None if open => Ok(None),
                Some(Val::Num(n)) if n.is_int() => Ok(n.as_pos_usize()),
                Some(Val::Num(n)) => Ok(Num::Int(round(n.as_f64()) as isize).as_pos_usize()),
                _ => Err(Error::str("Array/string slice indices must be integers")),
            };
            let (start, end): (Option<PosUsize>, _) =
                (bound("start", f64::floor)?, bound("end", f64::ceil)?);
            Ok(skip_take(start..end, len))
        }
        _ => Err(jqmsg::delete(key, &Val::Arr(Rc::default()))),
    }
}

/// Drop the elements in `ranges` (sorted, may overlap) from `list`.
pub(in super::super) fn remove_ranges(list: &mut Vec<Val>, ranges: &[(usize, usize)]) {
    let mut ranges = ranges.iter().peekable();
    let mut index = 0;
    list.retain(|_| {
        meter::tick();
        while ranges.next_if(|(_, end)| *end <= index).is_some() {}
        let keep = ranges.peek().is_none_or(|(start, _)| index < *start);
        index += 1;
        keep
    });
}

/// Drop `keys` (sorted) from `map`, which keeps its order.
pub(in super::super) fn remove_keys(map: &mut super::Map, keys: &[&Val]) {
    if let [key] = keys {
        map.shift_remove(*key);
        return;
    }
    map.retain(|key, _| keys.binary_search_by(|k| compare(k, key)).is_err());
}

#[cfg(not(feature = "experimental_jq"))]
impl super::Metered<Vec<Val>> {
    fn remove_ranges(&mut self, ranges: &[(usize, usize)]) {
        remove_ranges(self, ranges);
        self.resync();
    }
}

#[cfg(not(feature = "experimental_jq"))]
impl super::Metered<super::Map> {
    fn remove_keys(&mut self, keys: &[&Val]) {
        remove_keys(self, keys);
        self.resync();
    }
}
