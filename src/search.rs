//! Overview search: matches a location by its title, or by the folders inside it.

use crate::classify;
use crate::scan::TargetResult;
use crate::targets::Target;
use std::path::Path;

/// How a location matches a normalized query.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Hit {
    /// The location itself: shown whole, unfiltered.
    Title,
    /// Only this many of the items inside it.
    Inside(usize),
}

pub fn norm(q: &str) -> String {
    q.trim().to_lowercase()
}

/// Whether an item's own name (never its full path) or its owning app contains `q`.
pub fn item_matches(parent_id: &str, path: &str, q: &str) -> bool {
    let name = Path::new(path).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    // For installers `app` is a status ("App already installed"), not an app name.
    name.to_lowercase().contains(q) || (parent_id != "installers" && classify::classify(parent_id, &name).app.to_lowercase().contains(q))
}

/// None = no match. An empty query returns `Hit::Title`: shown, unfiltered.
pub fn hit(t: &Target, r: &TargetResult, q: &str) -> Option<Hit> {
    if t.name.to_lowercase().contains(q) {
        return Some(Hit::Title);
    }
    if !t.breakdown {
        return None;
    }
    // Empty items are hidden in the Inside list, so they don't count here either.
    let n = r.items.iter().filter(|it| it.bytes > 0 && item_matches(t.id, &it.path, q)).count();
    (n > 0).then_some(Hit::Inside(n))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scan::Item;
    use crate::targets;

    /// Search `id` holding `items` (path, bytes) for `q` as typed.
    fn search(id: &str, items: &[(&str, u64)], q: &str) -> Option<Hit> {
        let items = items.iter().map(|(p, b)| Item { path: p.to_string(), bytes: *b }).collect();
        let r = TargetResult { id: id.into(), bytes: 100, items, ..Default::default() };
        hit(targets::find(id).unwrap(), &r, &norm(q))
    }

    const CACHES: &[(&str, u64)] = &[
        ("/Users/me/Library/Caches/Google", 50),
        ("/Users/me/Library/Caches/com.example.notes", 30),
        ("/Users/me/Library/Caches/com.example.notes.helper", 20),
        ("/Users/me/Library/Caches/com.example.empty", 0),
    ];

    #[test]
    fn folder_name() {
        assert_eq!(search("user-caches", CACHES, "example.notes"), Some(Hit::Inside(2)));
        assert_eq!(search("user-caches", CACHES, "helper"), Some(Hit::Inside(1)));
    }

    #[test]
    fn owning_app() {
        assert_eq!(search("user-caches", CACHES, "chrome"), Some(Hit::Inside(1)));
    }

    #[test]
    fn case_and_whitespace() {
        assert_eq!(search("user-caches", CACHES, "  ChRoMe "), Some(Hit::Inside(1)));
        assert_eq!(search("user-caches", CACHES, "EXAMPLE.Notes\t"), Some(Hit::Inside(2)));
        for q in ["", "   "] {
            assert_eq!(search("user-caches", CACHES, q), Some(Hit::Title));
            assert_eq!(search("node_modules", &[], q), Some(Hit::Title));
        }
    }

    #[test]
    fn title_wins() {
        let items = &[("/Users/me/Library/Caches/user caches", 10)];
        assert_eq!(search("user-caches", items, "user caches"), Some(Hit::Title));
        assert_eq!(search("app-support", items, "user caches"), Some(Hit::Inside(1)));
    }

    #[test]
    fn never_matches() {
        // Zero-byte item.
        assert_eq!(search("user-caches", CACHES, "empty"), None);
        // Parent path components.
        assert_eq!(search("user-caches", CACHES, "library"), None);
        assert_eq!(search("user-caches", CACHES, "users"), None);
        // Locations that aren't broken down.
        assert_eq!(search("node_modules", &[("/Users/me/shop/node_modules", 10)], "modules/"), None);
        assert_eq!(search("build-dirs", &[("/Users/me/shop/.venv", 10)], ".venv"), None);
        assert_eq!(search("user-caches", CACHES, "nothing-like-this"), None);
    }

    #[test]
    fn installers_match_file_name_only() {
        let items = &[("/Users/me/Downloads/Sample-1.2.dmg", 10), ("/Applications/Install macOS Sample.app", 10)];
        assert_eq!(search("installers", items, "sample-1"), Some(Hit::Inside(1)));
        assert!(!item_matches("installers", items[0].0, "installed"));
        assert_eq!(search("installers", items, "already installed"), None);
        // "macOS installer" is the app label here, not the file name.
        assert_eq!(search("installers", items, "macos installer"), None);
    }
}
