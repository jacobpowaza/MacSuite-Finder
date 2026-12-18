//! Vim-style navigation (DESIGN-POWER-FEATURES §8; the selection design is logged in §9).
//!
//! The selection's `cursor` is the keyboard cursor. Normally the selection follows it (j/k
//! select one item, like the arrow keys). `v` pins the selection: from then on motions move
//! only the cursor, which is drawn as a focus ring, and `v` adds or removes the item under it.
//! `V` starts a visual range: the selection is what was marked before plus every item from the
//! item `V` was pressed on to the cursor. `V`, `v` or Escape ends the range and keeps what it
//! selected (marking continues); Escape outside a range clears the selection.
//!
//! The functions work on the folder's display order as names, so they can be tested without a
//! window or a folder listing.

use std::sync::Arc;

use ahash::AHashSet;

use crate::model::Selection;

#[derive(Clone, Debug, Default, PartialEq)]
pub enum Mode {
    /// The selection follows the cursor.
    #[default]
    Follow,
    /// The selection is pinned; motions move only the cursor.
    Marking,
    /// `V`: the selection is `base` plus the range from `anchor` to the cursor.
    Visual { anchor: Arc<str>, base: AHashSet<Arc<str>> },
}

impl Mode {
    /// The cursor is drawn as a ring (it can differ from the selection).
    pub fn detached(&self) -> bool {
        *self != Mode::Follow
    }
}

fn cursor(sel: &Selection, order: &[Arc<str>]) -> Option<(usize, Arc<str>)> {
    sel.cursor
        .as_ref()
        .and_then(|c| order.iter().position(|n| n == c))
        .or(if order.is_empty() { None } else { Some(0) })
        .map(|i| (i, order[i].clone()))
}

/// Move the cursor to `order[to]` (j/k, gg/G, Ctrl+d/u, n/N).
pub fn motion(mode: &mut Mode, sel: &mut Selection, order: &[Arc<str>], to: usize) {
    let Some(name) = order.get(to).cloned() else { return };
    match mode {
        Mode::Visual { anchor, base } => {
            let a = order.iter().position(|n| n == anchor).unwrap_or(to);
            let (lo, hi) = (a.min(to), a.max(to));
            sel.items.clone_from(base);
            sel.items.extend(order[lo..=hi].iter().cloned());
            sel.anchor = Some(anchor.clone());
            sel.cursor = Some(name);
        }
        Mode::Marking if !sel.is_empty() => sel.cursor = Some(name),
        _ => {
            *mode = Mode::Follow;
            sel.set_single(name);
        }
    }
}

/// `v`: pin the selection (when it is just the cursor's item), else add or remove the item
/// under the cursor. Inside a visual range it ends the range.
pub fn toggle(mode: &mut Mode, sel: &mut Selection, order: &[Arc<str>]) {
    let Some((_, c)) = cursor(sel, order) else { return };
    match mode {
        Mode::Visual { .. } => *mode = Mode::Marking,
        Mode::Follow if sel.len() == 1 && sel.contains(&c) => *mode = Mode::Marking,
        _ => {
            if !sel.items.remove(&c) {
                sel.items.insert(c.clone());
            }
            sel.cursor = Some(c.clone());
            sel.anchor = Some(c);
            *mode = Mode::Marking;
        }
    }
    if sel.is_empty() {
        *mode = Mode::Follow;
    }
}

/// `V`: start a visual range at the cursor, keeping what is already marked; inside a range,
/// end it.
pub fn visual(mode: &mut Mode, sel: &mut Selection, order: &[Arc<str>]) {
    if matches!(mode, Mode::Visual { .. }) {
        *mode = if sel.is_empty() { Mode::Follow } else { Mode::Marking };
        return;
    }
    let Some((i, c)) = cursor(sel, order) else { return };
    let base = if *mode == Mode::Marking { sel.items.clone() } else { AHashSet::new() };
    *mode = Mode::Visual { anchor: c, base };
    motion(mode, sel, order, i);
}

/// Escape: ends a visual range (keeping its selection) and returns true; otherwise the mode
/// goes back to Follow and the caller clears the selection.
pub fn escape(mode: &mut Mode) -> bool {
    if matches!(mode, Mode::Visual { .. }) {
        *mode = Mode::Marking;
        true
    } else {
        *mode = Mode::Follow;
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(v: &[&str]) -> Vec<Arc<str>> {
        v.iter().map(|s| Arc::from(*s)).collect()
    }
    fn selected(sel: &Selection, order: &[Arc<str>]) -> Vec<String> {
        order.iter().filter(|n| sel.contains(n)).map(|n| n.to_string()).collect()
    }

    #[test]
    fn marking_builds_a_multi_selection() {
        let order = names(&["a", "b", "c", "d", "e"]);
        let (mut mode, mut sel) = (Mode::Follow, Selection::default());
        motion(&mut mode, &mut sel, &order, 1); // j: follows
        assert_eq!(selected(&sel, &order), ["b"]);
        toggle(&mut mode, &mut sel, &order); // v pins b
        assert_eq!(mode, Mode::Marking);
        motion(&mut mode, &mut sel, &order, 3); // jj: only the cursor moves
        assert_eq!(selected(&sel, &order), ["b"]);
        assert_eq!(sel.cursor.as_deref(), Some("d"));
        toggle(&mut mode, &mut sel, &order); // v adds d
        assert_eq!(selected(&sel, &order), ["b", "d"]);
        motion(&mut mode, &mut sel, &order, 1);
        toggle(&mut mode, &mut sel, &order); // v on b removes it
        assert_eq!(selected(&sel, &order), ["d"]);
        assert!(!escape(&mut mode));
        assert_eq!(mode, Mode::Follow);
    }

    #[test]
    fn visual_range_extends_and_keeps_marks() {
        let order = names(&["a", "b", "c", "d", "e", "f"]);
        let (mut mode, mut sel) = (Mode::Follow, Selection::default());
        motion(&mut mode, &mut sel, &order, 0);
        toggle(&mut mode, &mut sel, &order); // a marked
        motion(&mut mode, &mut sel, &order, 2);
        visual(&mut mode, &mut sel, &order); // V at c
        motion(&mut mode, &mut sel, &order, 4); // extend to e
        assert_eq!(selected(&sel, &order), ["a", "c", "d", "e"]);
        motion(&mut mode, &mut sel, &order, 1); // back past the anchor
        assert_eq!(selected(&sel, &order), ["a", "b", "c"]);
        assert!(escape(&mut mode)); // range ends, selection stays
        assert_eq!(mode, Mode::Marking);
        motion(&mut mode, &mut sel, &order, 5);
        assert_eq!(selected(&sel, &order), ["a", "b", "c"]);
        assert_eq!(sel.cursor.as_deref(), Some("f"));
    }

    #[test]
    fn visual_from_follow_starts_fresh() {
        let order = names(&["a", "b", "c"]);
        let (mut mode, mut sel) = (Mode::Follow, Selection::default());
        motion(&mut mode, &mut sel, &order, 1);
        visual(&mut mode, &mut sel, &order);
        motion(&mut mode, &mut sel, &order, 2);
        assert_eq!(selected(&sel, &order), ["b", "c"]);
        visual(&mut mode, &mut sel, &order); // V again ends the range
        assert_eq!(mode, Mode::Marking);
        // Toggling the last marked item off returns to Follow.
        let mut one = Selection::default();
        let mut m = Mode::Marking;
        one.set_single(order[0].clone());
        toggle(&mut m, &mut one, &order);
        assert!(one.is_empty() && m == Mode::Follow);
    }
}
