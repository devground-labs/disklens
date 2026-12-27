//! What can be cleared without losing anything, and how much space that frees.

use crate::classify::{self, Info};
use crate::scan::{Item, Snapshot, TargetResult};
use crate::targets::{self, Group, Safety, Target};
use std::path::Path;

/// One thing worth clearing: an item inside a location, or the whole location.
pub struct Win<'a> {
    pub t: &'static Target,
    pub item: Option<&'a Item>,
    pub bytes: u64,
    /// Belongs to an app that seems to be uninstalled. A guess, so never present it as plainly safe.
    pub leftover: bool,
}

/// File or folder name of an item.
pub fn item_name(it: &Item) -> String {
    Path::new(&it.path).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()
}

fn clearable(info: &Info) -> bool {
    info.leftover || info.safety == Safety::Safe
}

/// What can be cleared in one location, including nested ones: the whole location when it's Safe,
/// or for broken-down locations the folders classified Safe or Leftover.
pub fn of_target<'a>(t: &'static Target, r: &'a TargetResult) -> Vec<Win<'a>> {
    if t.breakdown && !r.items.is_empty() {
        r.items
            .iter()
            .filter_map(|it| {
                let info = classify::classify(t.id, &item_name(it));
                clearable(&info).then_some(Win { t, item: Some(it), bytes: it.bytes, leftover: info.leftover })
            })
            .collect()
    } else if t.safety == Safety::Safe {
        vec![Win { t, item: None, bytes: r.bytes, leftover: false }]
    } else {
        vec![]
    }
}

/// Across the scan: non-nested, non-zero, optionally one group, largest first.
pub fn wins(s: &Snapshot, group: Option<Group>) -> Vec<Win<'_>> {
    let mut v: Vec<Win> = s
        .targets
        .iter()
        .filter_map(|r| targets::find(&r.id).filter(|t| !t.nested && group.is_none_or(|g| g == t.group)).map(|t| of_target(t, r)))
        .flatten()
        .filter(|w| w.bytes > 0)
        .collect();
    v.sort_by(|a, b| b.bytes.cmp(&a.bytes));
    v
}

/// Sum of `of_target`.
pub fn reclaimable(t: &'static Target, r: &TargetResult) -> u64 {
    of_target(t, r).iter().map(|w| w.bytes).sum()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn target(id: &str, bytes: u64, items: &[(&str, u64)]) -> TargetResult {
        let items = items.iter().map(|(p, b)| Item { path: format!("/Users/me/{p}"), bytes: *b }).collect();
        TargetResult { id: id.into(), bytes, items, ..Default::default() }
    }

    fn snapshot() -> Snapshot {
        let targets = vec![
            // Safe, Review (Playwright), System (com.apple.*) and empty folders.
            target("user-caches", 115, &[("Google", 50), ("ms-playwright", 40), ("com.apple.foo", 15), ("Yarn", 10), ("pip", 0)]),
            // A Review location with one Safe folder.
            target("sys-caches", 37, &[("Homebrew", 30), ("ms-playwright", 7)]),
            target("npm", 30, &[]),
            target("trash", 0, &[]),
            target("docker", 900, &[]),
            target("photos", 800, &[]),
            target("swap", 700, &[]),
            // Nested: already counted inside another row.
            target("brew-cache", 600, &[]),
            target("app-support", 500, &[("Slack", 500)]),
            // Not broken down: its items are only examples.
            target("node_modules", 60, &[("shop/node_modules", 25)]),
        ];
        Snapshot { targets, ..Default::default() }
    }

    fn list(s: &Snapshot, g: Option<Group>) -> Vec<(&str, String, u64)> {
        wins(s, g).iter().map(|w| (w.t.id, w.item.map(item_name).unwrap_or_default(), w.bytes)).collect()
    }

    #[test]
    fn safe_things_largest_first() {
        let expected = [
            ("node_modules", "", 60),
            ("user-caches", "Google", 50),
            // A tie keeps the scan order.
            ("sys-caches", "Homebrew", 30),
            ("npm", "", 30),
            ("user-caches", "Yarn", 10),
        ];
        assert_eq!(list(&snapshot(), None), expected.map(|(id, name, b)| (id, name.to_string(), b)));
    }

    #[test]
    fn leftovers_count_whatever_their_status() {
        let info = |safety, leftover| Info { app: String::new(), safety, note: "", cmd: None, leftover };
        for s in Safety::ALL {
            assert!(clearable(&info(s, true)));
            assert_eq!(clearable(&info(s, false)), s == Safety::Safe);
        }
    }

    #[test]
    fn no_nested_or_empty_entries() {
        let s = snapshot();
        assert!(wins(&s, None).iter().all(|w| !w.t.nested && w.bytes > 0));
        // Nested locations still have their own figure in the table.
        assert_eq!(reclaimable(targets::find("brew-cache").unwrap(), &s.targets[7]), 600);
    }

    #[test]
    fn adds_up_to_reclaimable() {
        let s = snapshot();
        let sum = |g: Option<Group>| -> u64 {
            s.targets.iter().filter_map(|r| targets::find(&r.id).filter(|t| !t.nested && g.is_none_or(|g| g == t.group)).map(|t| reclaimable(t, r))).sum()
        };
        for g in std::iter::once(None).chain(Group::ALL.map(Some)) {
            assert_eq!(wins(&s, g).iter().map(|w| w.bytes).sum::<u64>(), sum(g));
        }
        assert_eq!(sum(None), 180);
        assert_eq!(sum(Some(Group::Caches)), 90);
        assert_eq!(sum(Some(Group::Developer)), 90);
        assert_eq!(sum(Some(Group::Personal)), 0);
    }

    #[test]
    fn breakdown_without_items_is_one_entry() {
        let s = Snapshot { targets: vec![target("user-caches", 70, &[]), target("sys-caches", 50, &[])], ..Default::default() };
        // sys-caches is "Check first" as a whole, so nothing is known to be clearable.
        assert_eq!(list(&s, None), [("user-caches", String::new(), 70)]);
    }

    #[test]
    fn reclaimable_per_location() {
        let expected = [60, 30, 30, 0, 0, 0, 0, 600, 500, 60];
        let s = snapshot();
        assert_eq!(s.targets.iter().map(|r| reclaimable(targets::find(&r.id).unwrap(), r)).collect::<Vec<_>>(), expected);
    }
}
