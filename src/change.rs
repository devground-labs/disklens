//! How much a location, and each folder inside it, changed since an earlier scan.

use crate::scan::{Snapshot, TargetResult};
use crate::targets::{self, Safety};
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
/// When the latest scan could read the whole location, a base that could not is used only if there is no other.
pub fn baseline<'a>(history: &'a [Snapshot], id: &str) -> Option<(u64, &'a TargetResult)> {
    pick(history, id, |r| !r.items.is_empty() || r.bytes == 0)
}

/// The base choice of `baseline`, among scans where the location passes `usable`.
fn pick<'a>(history: &'a [Snapshot], id: &str, usable: impl Fn(&TargetResult) -> bool) -> Option<(u64, &'a TargetResult)> {
    let (latest, earlier) = history[history.len().saturating_sub(LOOK_BACK)..].split_last()?;
    let usable = earlier.iter().filter_map(|s| s.targets.iter().find(|r| r.id == id && usable(r)).map(|r| (s.ts, r)));
    let readable = latest.targets.iter().find(|r| r.id == id).is_some_and(|r| !r.denied);
    let choose = |only_readable: bool| {
        let mut scans = usable.clone().filter(move |(_, r)| !only_readable || !r.denied);
        let oldest = scans.clone().next();
        scans.rfind(|(ts, _)| ts + WEEK <= latest.ts).or(oldest)
    };
    choose(readable).or_else(|| choose(false))
}

/// One change per item of `cur`, in the same order. `limit` is how many items a scan saves.
/// A base that could not read everything saved unreadable folders as empty or left them out:
/// those get no change, since they may have been just as big then.
pub fn changes(base: &TargetResult, cur: &TargetResult, limit: usize) -> Vec<Option<Change>> {
    let then: HashMap<&str, u64> = base.items.iter().map(|it| (it.path.as_str(), it.bytes)).collect();
    // A full list may have been cut: a folder missing from it was at most as big as its smallest one.
    let floor = if base.items.len() >= limit { base.items.iter().map(|it| it.bytes).min().unwrap_or(0) } else { 0 };
    cur.items
        .iter()
        .map(|it| match then.get(it.path.as_str()) {
            Some(0) | None if base.denied => None,
            Some(b) => Some(Change { delta: it.bytes as i64 - *b as i64, kind: Kind::Exact }),
            None => Some(Change { delta: it.bytes.saturating_sub(floor) as i64, kind: if floor == 0 { Kind::New } else { Kind::AtLeast } }),
        })
        .collect()
}

/// Size change of a location from `base` to `cur`. None when it can't be told apart from data
/// that only became readable: a base that could not read everything left out what it couldn't read.
pub fn size_change(base: &TargetResult, cur: &TargetResult) -> Option<i64> {
    let diff = cur.bytes as i64 - base.bytes as i64;
    if !base.denied {
        return Some(diff);
    }
    if base.items.is_empty() {
        // Without items, only a latest scan that misses the same part compares.
        return cur.denied.then_some(diff);
    }
    // Folders that get no change were not readable in the base: leave all of them out.
    let unread: u64 = changes(base, cur, usize::MAX).iter().zip(&cur.items).filter(|(c, _)| c.is_none()).map(|(_, it)| it.bytes).sum();
    Some(diff - unread as i64)
}

/// (change since the previous scan, (time of the 7-day base, change since it)).
/// The 7-day base is chosen like `baseline`'s, but scans without items count too.
pub fn deltas(history: &[Snapshot], id: &str) -> (Option<i64>, Option<(u64, i64)>) {
    let window = &history[history.len().saturating_sub(LOOK_BACK)..];
    let Some((latest, earlier)) = window.split_last() else { return (None, None) };
    let Some(cur) = latest.targets.iter().find(|r| r.id == id) else { return (None, None) };
    let prev = earlier.iter().rev().find_map(|s| s.targets.iter().find(|r| r.id == id));
    let d1 = prev.and_then(|b| size_change(b, cur));
    let d7 = pick(window, id, |_| true).and_then(|(ts, b)| size_change(b, cur).map(|d| (ts, d)));
    (d1, d7)
}

/// A location that grew by at least the alert amount in its 7-day window.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Grower {
    pub id: &'static str,
    pub name: &'static str,
    pub grew: u64,
    /// Size in the latest scan.
    pub now: u64,
    /// Seconds between the base scan and the latest one.
    pub base_age: u64,
}

/// Locations in the latest scan whose 7-day growth is `min` or more, largest first.
/// Nested locations (counted inside another) and ones macOS manages are left out, and so are
/// ones whose base couldn't read everything while the latest scan could: a partly read folder
/// would count what just became readable as growth.
pub fn fast_growers(history: &[Snapshot], min: u64) -> Vec<Grower> {
    let Some(latest) = history.last() else { return vec![] };
    let mut v: Vec<Grower> = latest
        .targets
        .iter()
        .filter_map(|r| {
            let t = targets::find(&r.id).filter(|t| !t.nested && t.safety != Safety::System)?;
            // Same base as the 7-day figure (`deltas`).
            let (ts, base) = pick(history, t.id, |_| true)?;
            if base.denied && !r.denied {
                return None;
            }
            let d = size_change(base, r)?;
            (d > 0 && d as u64 >= min).then(|| Grower { id: t.id, name: t.name, grew: d as u64, now: r.bytes, base_age: latest.ts.saturating_sub(ts) })
        })
        .collect();
    v.sort_by(|a, b| b.grew.cmp(&a.grew));
    v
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
        let exact = |delta| Some(Change { delta, kind: Kind::Exact });
        assert_eq!(changes(&base, &cur, 80), [exact(60), exact(0), exact(-70)]);
        // The same goes for a list that was cut.
        assert_eq!(changes(&base, &cur, 4), [exact(60), exact(0), exact(-70)]);
    }

    #[test]
    fn folders_missing_from_the_base() {
        let cur = loc(0, &[("new", 70), ("small", 3)]);
        let change = |delta, kind| Some(Change { delta, kind });
        let short = loc(0, &[("a", 50), ("b", 10)]);
        assert_eq!(changes(&short, &cur, 3), [change(70, Kind::New), change(3, Kind::New)]);
        assert_eq!(changes(&loc(0, &[]), &cur, 3), [change(70, Kind::New), change(3, Kind::New)]);
        // Full list: only the part above its smallest folder is certain, and never less than nothing.
        assert_eq!(changes(&short, &cur, 2), [change(60, Kind::AtLeast), change(0, Kind::AtLeast)]);
        // Full, but down to empty folders: nothing with a size was cut.
        assert_eq!(changes(&loc(0, &[("a", 50), ("b", 0)]), &cur, 2), [change(70, Kind::New), change(3, Kind::New)]);
    }

    fn denied(mut r: TargetResult) -> TargetResult {
        r.denied = true;
        r
    }

    #[test]
    fn denied_base_gives_no_change_for_unread_folders() {
        let base = denied(loc(50, &[("readable", 50), ("locked", 0)]));
        let cur = loc(0, &[("readable", 80), ("locked", 3_000), ("unseen", 2_000)]);
        let exact = |delta| Some(Change { delta, kind: Kind::Exact });
        // Normal folders still compare; empty or missing ones may just not have been readable.
        assert_eq!(changes(&base, &cur, 80), [exact(30), None, None]);
        // Also when the list was full.
        assert_eq!(changes(&base, &cur, 2), [exact(30), None, None]);
        // A readable base keeps its figures for the same folders.
        let mut ok = base.clone();
        ok.denied = false;
        assert_eq!(changes(&ok, &cur, 80), [exact(30), exact(3_000), Some(Change { delta: 2_000, kind: Kind::New })]);
    }

    #[test]
    fn baseline_prefers_a_readable_scan() {
        let locked = |age| scan(age, denied(loc(5, &[("a", 5)])));
        // Latest readable: a readable base, even if it is newer than a week.
        assert_eq!(base_age(&[locked(20 * DAY), locked(8 * DAY), full(2 * DAY), full(0)]), Some(2 * DAY));
        assert_eq!(base_age(&[locked(20 * DAY), full(10 * DAY), locked(8 * DAY), full(0)]), Some(10 * DAY));
        // Only unreadable ones: still used (changes() leaves out what it could not read).
        assert_eq!(base_age(&[locked(20 * DAY), locked(8 * DAY), full(0)]), Some(8 * DAY));
        // Latest unreadable too: the usual choice.
        assert_eq!(base_age(&[full(20 * DAY), locked(8 * DAY), locked(0)]), Some(8 * DAY));
    }

    const GB: u64 = 1_000_000_000;

    /// The case from the last review: unreadable 1 GB + locked folder saved as 0, then readable.
    fn locked_then_open() -> (TargetResult, TargetResult) {
        let base = denied(loc(GB, &[("readable", GB), ("locked", 0)]));
        let cur = loc(10 * GB, &[("readable", 2 * GB), ("locked", 5 * GB), ("unseen", 3 * GB)]);
        (base, cur)
    }

    #[test]
    fn size_change_readable_base() {
        assert_eq!(size_change(&loc(5 * GB, &[]), &loc(7 * GB, &[])), Some(2 * GB as i64));
        assert_eq!(size_change(&loc(7 * GB, &[("a", 7 * GB)]), &denied(loc(5 * GB, &[]))), Some(-2 * GB as i64));
    }

    #[test]
    fn size_change_leaves_out_what_the_base_could_not_read() {
        let (base, cur) = locked_then_open();
        assert_eq!(size_change(&base, &cur), Some(GB as i64));
        // Same total as the Inside tab's figures.
        let inside: i64 = changes(&base, &cur, 80).iter().flatten().map(|c| c.delta).sum();
        assert_eq!(size_change(&base, &cur), Some(inside));
        // Without items: unknown if the latest could read more, a plain difference if it could not either.
        assert_eq!(size_change(&denied(loc(GB, &[])), &cur), None);
        assert_eq!(size_change(&denied(loc(GB, &[])), &denied(loc(3 * GB, &[]))), Some(2 * GB as i64));
    }

    fn sized(age: u64, bytes: u64) -> Snapshot {
        scan(age, loc(bytes, &[]))
    }

    #[test]
    fn deltas_with_readable_scans() {
        assert_eq!(deltas(&[], "user-caches"), (None, None));
        assert_eq!(deltas(&[sized(0, 5)], "user-caches"), (None, None));
        assert_eq!(deltas(&[sized(DAY, 5), sized(0, 9)], "npm"), (None, None));
        // Previous scan for the first, the newest scan a week old for the second; scans without items count.
        let h = [sized(30 * DAY, 1), sized(8 * DAY, 2), sized(3 * DAY, 4), sized(DAY, 7), sized(0, 10)];
        assert_eq!(deltas(&h, "user-caches"), (Some(3), Some((NOW - 8 * DAY, 8))));
        // Nothing a week old: the oldest.
        assert_eq!(deltas(&h[2..], "user-caches"), (Some(3), Some((NOW - 3 * DAY, 6))));
        // A scan without the location is skipped.
        let other = Snapshot { ts: NOW - DAY / 2, ..Default::default() };
        assert_eq!(deltas(&[sized(2 * DAY, 4), sized(DAY, 7), other, sized(0, 10)], "user-caches"), (Some(3), Some((NOW - 2 * DAY, 6))));
    }

    #[test]
    fn deltas_leave_out_newly_readable_data() {
        let (base, cur) = locked_then_open();
        let h = [scan(8 * DAY, base.clone()), scan(0, cur.clone())];
        assert_eq!(deltas(&h, "user-caches"), (Some(GB as i64), Some((NOW - 8 * DAY, GB as i64))));
        // Old scans without items: no figure.
        let h = [scan(8 * DAY, denied(loc(GB, &[]))), scan(0, cur)];
        assert_eq!(deltas(&h, "user-caches"), (None, None));
    }

    #[test]
    fn deltas_prefer_a_readable_week_base() {
        let base7 = |h: &[Snapshot]| deltas(h, "user-caches").1.map(|(ts, _)| NOW - ts);
        let locked = |age| scan(age, denied(loc(5, &[("a", 5)])));
        assert_eq!(base7(&[locked(20 * DAY), locked(8 * DAY), full(2 * DAY), full(0)]), Some(2 * DAY));
        assert_eq!(base7(&[locked(20 * DAY), full(10 * DAY), locked(8 * DAY), full(0)]), Some(10 * DAY));
        assert_eq!(base7(&[locked(20 * DAY), locked(8 * DAY), full(0)]), Some(8 * DAY));
        assert_eq!(base7(&[full(20 * DAY), locked(8 * DAY), locked(0)]), Some(8 * DAY));
    }

    fn at(id: &str, bytes: u64) -> TargetResult {
        TargetResult { id: id.into(), bytes, ..Default::default() }
    }

    #[test]
    fn fast_growers_pick_and_order() {
        let then = Snapshot { ts: NOW - 8 * DAY, targets: vec![at("xcode-derived", GB), at("npm", GB), at("brew-cache", 0), at("swap", 0), at("downloads", GB)], ..Default::default() };
        let now = Snapshot { ts: NOW, targets: vec![at("xcode-derived", 9 * GB), at("npm", 6 * GB - 1), at("brew-cache", 9 * GB), at("swap", 9 * GB), at("downloads", 7 * GB)], ..Default::default() };
        let h = [then, now];
        let g = fast_growers(&h, 5 * GB);
        assert_eq!(g.iter().map(|g| g.id).collect::<Vec<_>>(), ["xcode-derived", "downloads"]);
        assert_eq!(g[0], Grower { id: "xcode-derived", name: "Xcode DerivedData", grew: 8 * GB, now: 9 * GB, base_age: 8 * DAY });
        // Exactly the amount counts.
        assert_eq!(fast_growers(&h, 6 * GB).len(), 2);
        assert_eq!(fast_growers(&h, 6 * GB + 1).len(), 1);
        assert!(fast_growers(&h[1..], GB).is_empty());
    }

    #[test]
    fn fast_growers_skip_newly_readable_data() {
        let (mut base, mut cur) = locked_then_open();
        base.id = "downloads".into();
        cur.id = "downloads".into();
        let h = [Snapshot { ts: NOW - 8 * DAY, targets: vec![base], ..Default::default() }, Snapshot { ts: NOW, targets: vec![cur.clone()], ..Default::default() }];
        // The latest scan reads what the base couldn't: no alert, even for the real 1 GB.
        assert!(fast_growers(&h, 1).is_empty());
        let h = [Snapshot { ts: NOW - 8 * DAY, targets: vec![denied(at("downloads", GB))], ..Default::default() }, Snapshot { ts: NOW, targets: vec![cur], ..Default::default() }];
        assert!(fast_growers(&h, 1).is_empty());
    }

    fn downloads(r: TargetResult) -> TargetResult {
        TargetResult { id: "downloads".into(), ..r }
    }

    #[test]
    fn no_alert_after_full_disk_access() {
        // A partly read folder was saved with what could be read (1 GB), and is fully read now.
        let base = downloads(denied(loc(2 * GB, &[("Containers", GB), ("a", GB)])));
        let cur = downloads(loc(10 * GB, &[("Containers", 9 * GB), ("a", GB)]));
        let h = [Snapshot { ts: NOW - 8 * DAY, targets: vec![base.clone()], ..Default::default() }, Snapshot { ts: NOW, targets: vec![cur], ..Default::default() }];
        assert!(fast_growers(&h, GB).is_empty());
        // Both scans missing the same part still compare.
        let cur = downloads(denied(loc(9 * GB, &[("Containers", GB), ("a", 8 * GB)])));
        let h = [Snapshot { ts: NOW - 8 * DAY, targets: vec![base], ..Default::default() }, Snapshot { ts: NOW, targets: vec![cur], ..Default::default() }];
        assert_eq!(fast_growers(&h, 5 * GB).iter().map(|g| g.grew).collect::<Vec<_>>(), [7 * GB]);
    }

    #[test]
    fn growth_order() {
        let mut v = [(-50, 900), (0, 10), (20, 5), (0, 40), (-5, 1), (300, 2), (20, 8)];
        v.sort_by(|a, b| by_growth(*a, *b));
        assert_eq!(v, [(300, 2), (20, 8), (20, 5), (0, 40), (0, 10), (-5, 1), (-50, 900)]);
    }
}
