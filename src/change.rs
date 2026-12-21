//! How much each folder inside a location changed since an earlier scan.

use crate::scan::{Snapshot, TargetResult};
use std::cmp::Ordering;
use std::collections::HashMap;

/// Scans looked back at, including the latest.
const LOOK_BACK: usize = 120;
const WEEK: u64 = 7 * 86400;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    /// In both scans.
    Exact,
    /// Not there in the base scan.
    New,
    /// The base scan's list was cut before this folder, so it grew by this much or more.
    AtLeast,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Change {
    pub delta: i64,
    pub kind: Kind,
}

/// (time of the base scan, the location in it). `history` includes the latest scan, last.
/// The base is the newest scan at least a week older than the latest, else the oldest one.
/// Scans from before items were saved have a size but no items; they would make every folder look new.
pub fn baseline<'a>(history: &'a [Snapshot], id: &str) -> Option<(u64, &'a TargetResult)> {
    let (latest, earlier) = history[history.len().saturating_sub(LOOK_BACK)..].split_last()?;
    let mut usable = earlier.iter().filter_map(|s| s.targets.iter().find(|r| r.id == id && (!r.items.is_empty() || r.bytes == 0)).map(|r| (s.ts, r)));
    let oldest = usable.clone().next();
    usable.rfind(|(ts, _)| ts + WEEK <= latest.ts).or(oldest)
}

/// One change per item of `cur`, in the same order. `limit` is how many items a scan saves.
pub fn changes(base: &TargetResult, cur: &TargetResult, limit: usize) -> Vec<Change> {
    let then: HashMap<&str, u64> = base.items.iter().map(|it| (it.path.as_str(), it.bytes)).collect();
    // A full list may have been cut: a folder missing from it was at most as big as its smallest one.
    let floor = if base.items.len() >= limit { base.items.iter().map(|it| it.bytes).min().unwrap_or(0) } else { 0 };
    cur.items
        .iter()
        .map(|it| match then.get(it.path.as_str()) {
            Some(b) => Change { delta: it.bytes as i64 - *b as i64, kind: Kind::Exact },
            None => Change { delta: it.bytes.saturating_sub(floor) as i64, kind: if floor == 0 { Kind::New } else { Kind::AtLeast } },
        })
        .collect()
}

/// Sort order for (change, size): largest increase first, decreases last, ties by size.
pub fn by_growth(a: (i64, u64), b: (i64, u64)) -> Ordering {
    b.cmp(&a)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scan::Item;

    const DAY: u64 = 86400;
    const NOW: u64 = 100 * DAY;

    fn loc(bytes: u64, items: &[(&str, u64)]) -> TargetResult {
        let items = items.iter().map(|(n, b)| Item { path: format!("/Users/me/Library/Caches/{n}"), bytes: *b }).collect();
        TargetResult { id: "user-caches".into(), bytes, items, ..Default::default() }
    }

    /// A scan taken `age` seconds before the latest one.
    fn scan(age: u64, r: TargetResult) -> Snapshot {
        Snapshot { ts: NOW - age, targets: vec![r], ..Default::default() }
    }

    fn full(age: u64) -> Snapshot {
        scan(age, loc(5, &[("a", 5)]))
    }

    /// Age of the base scan.
    fn base_age(history: &[Snapshot]) -> Option<u64> {
        baseline(history, "user-caches").map(|(ts, _)| NOW - ts)
    }

    #[test]
    fn baseline_is_a_week_old_or_the_oldest() {
        assert_eq!(base_age(&[full(30 * DAY), full(9 * DAY), full(8 * DAY), full(DAY), full(0)]), Some(8 * DAY));
        // Exactly 7 days counts, a second less doesn't.
        assert_eq!(base_age(&[full(9 * DAY), full(7 * DAY), full(0)]), Some(7 * DAY));
        assert_eq!(base_age(&[full(9 * DAY), full(7 * DAY - 1), full(0)]), Some(9 * DAY));
        // Nothing that old: the oldest.
        assert_eq!(base_age(&[full(3 * DAY), full(DAY), full(0)]), Some(3 * DAY));
    }

    #[test]
    fn baseline_is_never_the_latest() {
        assert_eq!(base_age(&[]), None);
        assert_eq!(base_age(&[full(0)]), None);
        assert!(baseline(&[full(DAY), full(0)], "npm").is_none());
    }

    #[test]
    fn baseline_skips_scans_without_items() {
        let bare = |age| scan(age, loc(5, &[]));
        assert_eq!(base_age(&[full(20 * DAY), bare(8 * DAY), full(DAY), full(0)]), Some(20 * DAY));
        assert_eq!(base_age(&[bare(9 * DAY), bare(8 * DAY), full(2 * DAY), full(DAY), full(0)]), Some(2 * DAY));
        assert_eq!(base_age(&[bare(9 * DAY), full(0)]), None);
        // A location that really was empty is usable.
        assert_eq!(base_age(&[full(20 * DAY), scan(8 * DAY, loc(0, &[])), full(0)]), Some(8 * DAY));
    }

    #[test]
    fn baseline_looks_back_120_scans() {
        let history: Vec<Snapshot> = (0..200).rev().map(|i| full(i * 60)).collect();
        assert_eq!(base_age(&history), Some(119 * 60));
    }

    #[test]
    fn folders_in_both_scans() {
        let base = loc(0, &[("shrunk", 90), ("same", 50), ("grown", 10), ("gone", 5)]);
        let cur = loc(0, &[("grown", 70), ("same", 50), ("shrunk", 20)]);
        let exact = |delta| Change { delta, kind: Kind::Exact };
        assert_eq!(changes(&base, &cur, 80), [exact(60), exact(0), exact(-70)]);
        // The same goes for a list that was cut.
        assert_eq!(changes(&base, &cur, 4), [exact(60), exact(0), exact(-70)]);
    }

    #[test]
    fn folders_missing_from_the_base() {
        let cur = loc(0, &[("new", 70), ("small", 3)]);
        let change = |delta, kind| Change { delta, kind };
        let short = loc(0, &[("a", 50), ("b", 10)]);
        assert_eq!(changes(&short, &cur, 3), [change(70, Kind::New), change(3, Kind::New)]);
        assert_eq!(changes(&loc(0, &[]), &cur, 3), [change(70, Kind::New), change(3, Kind::New)]);
        // Full list: only the part above its smallest folder is certain, and never less than nothing.
        assert_eq!(changes(&short, &cur, 2), [change(60, Kind::AtLeast), change(0, Kind::AtLeast)]);
        // Full, but down to empty folders: nothing with a size was cut.
        assert_eq!(changes(&loc(0, &[("a", 50), ("b", 0)]), &cur, 2), [change(70, Kind::New), change(3, Kind::New)]);
    }

    #[test]
    fn growth_order() {
        let mut v = [(-50, 900), (0, 10), (20, 5), (0, 40), (-5, 1), (300, 2), (20, 8)];
        v.sort_by(|a, b| by_growth(*a, *b));
        assert_eq!(v, [(300, 2), (20, 8), (20, 5), (0, 40), (0, 10), (-5, 1), (-50, 900)]);
    }
}
