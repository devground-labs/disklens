//! Menu-bar icon, free-space readout, and low-space and fast-growth notifications.

use crate::app::fmt_bytes;
use crate::change::{self, Grower};
use crate::{logo, scan, store};
use eframe::egui;
use std::sync::atomic::{AtomicU64, Ordering};
use std::cell::RefCell;
use std::sync::Arc;
use std::time::Duration;
use tray_icon::menu::{CheckMenuItem, Menu, MenuEvent, MenuItem, PredefinedMenuItem, Submenu};
use tray_icon::{Icon, TrayIcon, TrayIconBuilder};

const THRESHOLDS: [u64; 6] = [0, 5, 10, 20, 30, 50];
/// Growth alert amounts in GB (0 = off).
const GROWTH_STEPS: [u64; 5] = [0, 2, 5, 10, 20];
const WEEK: u64 = 7 * 86400;
const CHECK_EVERY: Duration = Duration::from_secs(60);
const REALERT_AFTER_SECS: u64 = 6 * 3600;
/// Record a free-space sample this often, or sooner when free space moves by SAMPLE_DELTA.
const SAMPLE_EVERY_SECS: u64 = 15 * 60;
const SAMPLE_DELTA: u64 = 500_000_000;

thread_local! {
    /// The tray icon must stay on the main thread; other threads reach it via the main dispatch queue.
    static TRAY: RefCell<Option<Tray>> = const { RefCell::new(None) };
}

/// State shared between the menu callbacks, the monitor thread and the UI thread.
pub struct Shared {
    pub free: AtomicU64,
    pub threshold_gb: AtomicU64,
    pub growth_gb: AtomicU64,
}

pub struct Tray {
    icon: TrayIcon,
    status: MenuItem,
    checks: Vec<(u64, CheckMenuItem)>,
    growth_checks: Vec<(u64, CheckMenuItem)>,
    shared: Arc<Shared>,
    shown: (u64, u64, u64, u64), // (free GB tenths shown, threshold shown, alert state, growth amount shown)
}

/// The DiskLens mark as a template (monochrome) menu-bar glyph.
fn glyph() -> Icon {
    const N: u32 = 44;
    Icon::from_rgba(logo::glyph_rgba(N), N, N).expect("icon")
}

pub(crate) fn notify(title: &str, body: &str) {
    let esc = |s: &str| s.replace('\\', "\\\\").replace('"', "\\\"");
    let script = format!("display notification \"{}\" with title \"{}\" sound name \"Funk\"", esc(body), esc(title));
    let _ = std::process::Command::new("osascript").args(["-e", &script]).output();
}

fn monitor(shared: Arc<Shared>) {
    let mut last_alert: Option<(u64, u64)> = None; // (timestamp, free at alert)
    let mut last_sample = store::load_disk_log().last().map(|s| (s.ts, s.free));
    loop {
        let disk = scan::disk_info();
        let free = disk.free;
        if free > 0 {
            shared.free.store(free, Ordering::Relaxed);
            let now = scan::now();
            let due = last_sample.is_none_or(|(ts, f)| now.saturating_sub(ts) >= SAMPLE_EVERY_SECS || f.abs_diff(free) >= SAMPLE_DELTA);
            if due {
                store::append_disk_sample(store::DiskSample { ts: now, total: disk.total, free });
                last_sample = Some((now, free));
            }
        }
        dispatch2::DispatchQueue::main().exec_async(refresh);
        let thr = shared.threshold_gb.load(Ordering::Relaxed) * 1_000_000_000;
        if thr == 0 || free >= thr + 1_000_000_000 {
            last_alert = None; // recovered (with 1 GB hysteresis)
        } else if free > 0 && free < thr {
            let now = scan::now();
            let again = match last_alert {
                None => true,
                Some((t, f)) => now.saturating_sub(t) > REALERT_AFTER_SECS || free + 2_000_000_000 < f,
            };
            if again {
                last_alert = Some((now, free));
                let safe: u64 = store::load()
                    .last()
                    .map(|s| s.targets.iter().filter(|r| crate::targets::find(&r.id).is_some_and(|t| t.safety == crate::targets::Safety::Safe && !t.nested)).map(|r| r.bytes).sum())
                    .unwrap_or(0);
                let hint = if safe > 0 { format!(" About {} looks safe to reclaim.", fmt_bytes(safe)) } else { String::new() };
                notify("DiskLens: low disk space", &format!("Only {} free (alert level {} GB).{hint}", fmt_bytes(free), thr / 1_000_000_000));
            }
        }
        std::thread::sleep(CHECK_EVERY);
    }
}

impl Tray {
    fn new(ctx: &egui::Context) -> Option<Tray> {
        let settings = store::load_settings();
        let shared = Arc::new(Shared {
            free: AtomicU64::new(scan::disk_info().free),
            threshold_gb: AtomicU64::new(settings.threshold_gb),
            growth_gb: AtomicU64::new(settings.growth_gb),
        });

        let menu = Menu::new();
        let status = MenuItem::new("Free space: …", false, None);
        let open = MenuItem::new("Open DiskLens", true, None);
        let quit = MenuItem::new("Quit DiskLens", true, None);
        let about = MenuItem::new(format!("DiskLens {} · by devground-labs", env!("CARGO_PKG_VERSION")), false, None);
        let sub = Submenu::new("Alert when free space below", true);
        let mut checks = vec![];
        for gb in THRESHOLDS {
            let label = if gb == 0 { "Off".to_string() } else { format!("{gb} GB") };
            let c = CheckMenuItem::new(label, true, gb == settings.threshold_gb, None);
            let _ = sub.append(&c);
            checks.push((gb, c));
        }
        let grow = Submenu::new("Alert when a location grows fast", true);
        let mut growth_checks = vec![];
        for gb in GROWTH_STEPS {
            let label = if gb == 0 { "Off".to_string() } else { format!("{gb} GB in a week") };
            let c = CheckMenuItem::new(label, true, gb == settings.growth_gb, None);
            let _ = grow.append(&c);
            growth_checks.push((gb, c));
        }
        let _ = menu.append_items(&[&status, &PredefinedMenuItem::separator(), &open, &sub, &grow, &PredefinedMenuItem::separator(), &about, &quit]);

        let icon = TrayIconBuilder::new().with_menu(Box::new(menu)).with_icon_templated(glyph()).with_tooltip("DiskLens").build().ok()?;

        let (open_id, quit_id) = (open.id().clone(), quit.id().clone());
        let ids: Vec<_> = checks.iter().map(|(gb, c)| (c.id().clone(), *gb)).collect();
        let growth_ids: Vec<_> = growth_checks.iter().map(|(gb, c)| (c.id().clone(), *gb)).collect();
        let (sh, ctx2) = (shared.clone(), ctx.clone());
        MenuEvent::set_event_handler(Some(move |ev: MenuEvent| {
            if ev.id == open_id {
                ctx2.send_viewport_cmd(egui::ViewportCommand::Visible(true));
                ctx2.send_viewport_cmd(egui::ViewportCommand::Focus);
            } else if ev.id == quit_id {
                std::process::exit(0);
            } else if let Some((_, gb)) = ids.iter().find(|(id, _)| *id == ev.id) {
                sh.threshold_gb.store(*gb, Ordering::Relaxed);
                save_settings(&sh);
            } else if let Some((_, gb)) = growth_ids.iter().find(|(id, _)| *id == ev.id) {
                sh.growth_gb.store(*gb, Ordering::Relaxed);
                save_settings(&sh);
            }
            refresh();
            ctx2.request_repaint();
        }));

        let sh = shared.clone();
        std::thread::spawn(move || monitor(sh));
        Some(Tray { icon, status, checks, growth_checks, shared, shown: (u64::MAX, u64::MAX, 0, u64::MAX) })
    }

    fn sync(&mut self) {
        let free = self.shared.free.load(Ordering::Relaxed);
        let thr = self.shared.threshold_gb.load(Ordering::Relaxed);
        let low = (thr > 0 && free < thr * 1_000_000_000) as u64;
        let growth = self.shared.growth_gb.load(Ordering::Relaxed);
        // Always: macOS unchecks a checked item when it is clicked again, though the choice stays.
        for (items, chosen) in [(&self.checks, thr), (&self.growth_checks, growth)] {
            for (g, c) in items {
                if let Some(on) = fix_mark(c.is_checked(), *g, chosen) {
                    c.set_checked(on);
                }
            }
        }
        let key = (free / 100_000_000, thr, low, growth);
        if key == self.shown {
            return;
        }
        self.shown = key;
        let gb = format!("{:.0} GB", free as f64 / 1e9);
        self.icon.set_title(Some(if low == 1 { format!("⚠ {gb}") } else { gb }));
        self.status.set_text(format!("Free space: {}{}", fmt_bytes(free), if low == 1 { "  (low)" } else { "" }));
    }
}

/// The checkmark a menu item showing `step` needs when `chosen` is picked, if it doesn't show it now.
fn fix_mark(checked: bool, step: u64, chosen: u64) -> Option<bool> {
    (checked != (step == chosen)).then_some(step == chosen)
}

/// Saves both menu choices, so changing one keeps the other.
fn save_settings(sh: &Shared) {
    store::save_settings(&store::Settings { threshold_gb: sh.threshold_gb.load(Ordering::Relaxed), growth_gb: sh.growth_gb.load(Ordering::Relaxed) });
}

/// Whether a location that grew fast should be named again. `bytes` is its size now, `min` the alert amount.
/// Yes if it never was, a week has passed, or it grew by another full amount since.
fn due(prev: Option<&store::Alerted>, now_ts: u64, bytes: u64, min: u64) -> bool {
    prev.is_none_or(|a| now_ts >= a.ts.saturating_add(WEEK) || bytes >= a.bytes.saturating_add(min))
}

/// "in the last 8 days", "in the last day", "in the last 5 hours", "in the last hour".
fn period(secs: u64) -> String {
    match (secs / 86400, secs / 3600) {
        (1, _) => "in the last day".into(),
        (d, _) if d > 1 => format!("in the last {d} days"),
        (_, h) if h >= 2 => format!("in the last {h} hours"),
        _ => "in the last hour".into(),
    }
}

/// Notification text naming the fastest grower (the first) and counting the rest.
fn growth_text(due: &[Grower], min_gb: u64) -> String {
    let Some(g) = due.first() else { return String::new() };
    let mut s = format!("{} grew {} {}. It now takes {}.", g.name, fmt_bytes(g.grew), period(g.base_age), fmt_bytes(g.now));
    match due.len() - 1 {
        0 => {}
        1 => s += &format!(" 1 other location also grew by {min_gb} GB or more."),
        n => s += &format!(" {n} other locations also grew by {min_gb} GB or more."),
    }
    s
}

/// After a finished scan: one notification if locations grew by the chosen amount in about a week
/// and weren't named recently. Remembers who was named in alerts.json.
pub fn check_growth(history: &[scan::Snapshot]) {
    let gb = store::load_settings().growth_gb;
    let Some(latest) = history.last() else { return };
    if gb == 0 {
        return;
    }
    let min = gb * 1_000_000_000;
    let mut alerts = store::load_alerts();
    let due: Vec<Grower> = change::fast_growers(history, min).into_iter().filter(|g| due(alerts.get(g.id), latest.ts, g.now, min)).collect();
    if due.is_empty() {
        return;
    }
    for g in &due {
        alerts.insert(g.id.to_string(), store::Alerted { ts: latest.ts, bytes: g.now });
    }
    store::save_alerts(&alerts);
    let body = growth_text(&due, gb);
    // osascript waits until the notification is posted; keep it off the UI thread.
    std::thread::spawn(move || notify("DiskLens: fast growth", &body));
}

#[cfg(test)]
mod tests {
    use super::*;

    const GB: u64 = 1_000_000_000;
    const DAY: u64 = 86400;

    #[test]
    fn due_once_per_week_or_step() {
        let prev = store::Alerted { ts: 100 * DAY, bytes: 20 * GB };
        assert!(due(None, 100 * DAY, 20 * GB, 5 * GB));
        assert!(!due(Some(&prev), 100 * DAY, 20 * GB, 5 * GB));
        assert!(!due(Some(&prev), 106 * DAY, 25 * GB - 1, 5 * GB));
        assert!(due(Some(&prev), 107 * DAY, 20 * GB, 5 * GB));
        assert!(due(Some(&prev), 101 * DAY, 25 * GB, 5 * GB));
        // A hand-edited alerts.json can't make it overflow.
        let odd = store::Alerted { ts: u64::MAX, bytes: u64::MAX };
        assert!(!due(Some(&odd), 100 * DAY, 20 * GB, 5 * GB));
    }

    #[test]
    fn checkmarks_follow_the_choice() {
        // Clicking the chosen entry again: macOS unchecked it, put the mark back.
        assert_eq!(fix_mark(false, 5, 5), Some(true));
        assert_eq!(fix_mark(true, 10, 5), Some(false));
        assert_eq!(fix_mark(true, 5, 5), None);
        assert_eq!(fix_mark(false, 10, 5), None);
    }

    fn grower(name: &'static str, grew: u64, base_age: u64) -> Grower {
        Grower { id: "xcode-derived", name, grew, now: 23_400_000_000, base_age }
    }

    #[test]
    fn growth_wording() {
        let one = [grower("Xcode DerivedData", 8_200_000_000, 7 * DAY + 3600)];
        assert_eq!(growth_text(&one, 5), "Xcode DerivedData grew 8.20 GB in the last 7 days. It now takes 23.4 GB.");
        let two = [one[0].clone(), grower("npm cache", 6 * GB, 7 * DAY)];
        assert!(growth_text(&two, 5).ends_with("23.4 GB. 1 other location also grew by 5 GB or more."));
        let three = [one[0].clone(), two[1].clone(), two[1].clone()];
        assert!(growth_text(&three, 2).ends_with("23.4 GB. 2 other locations also grew by 2 GB or more."));
        assert_eq!(growth_text(&[], 5), "");
    }

    #[test]
    fn growth_periods() {
        assert_eq!(period(8 * DAY), "in the last 8 days");
        assert_eq!(period(2 * DAY - 1), "in the last day");
        assert_eq!(period(DAY), "in the last day");
        assert_eq!(period(DAY - 1), "in the last 23 hours");
        assert_eq!(period(2 * 3600), "in the last 2 hours");
        assert_eq!(period(2 * 3600 - 1), "in the last hour");
        assert_eq!(period(0), "in the last hour");
    }
}

/// Create the menu-bar item (must be called on the main thread). Returns false if it couldn't be created.
pub fn init(ctx: &egui::Context) -> bool {
    match Tray::new(ctx) {
        Some(t) => {
            TRAY.with(|c| *c.borrow_mut() = Some(t));
            refresh();
            true
        }
        None => false,
    }
}

/// Update the title and menu from the latest shared state (main thread only).
pub fn refresh() {
    TRAY.with(|c| {
        if let Ok(mut c) = c.try_borrow_mut() {
            if let Some(t) = c.as_mut() {
                t.sync();
            }
        }
    });
}
