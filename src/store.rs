//! Persists scan history as JSON in ~/Library/Application Support/DiskLens.

use crate::scan::{self, Snapshot};
use serde::de::DeserializeOwned;
use std::collections::HashMap;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

const MAX_SNAPSHOTS: usize = 400;

/// Set when history.json exists but couldn't be read: saving would replace it.
static NO_SAVE: AtomicBool = AtomicBool::new(false);

fn file() -> PathBuf {
    let base = dirs::data_dir().unwrap_or_else(|| PathBuf::from("."));
    let dir = base.join("DiskLens");
    // Carry history over from before the rename.
    let old = base.join("SysDataMonitor");
    if !dir.exists() && old.exists() {
        let _ = fs::rename(&old, &dir);
    }
    let _ = fs::create_dir_all(&dir);
    dir.join("history.json")
}

/// Why a list file gave no list.
#[derive(Debug, PartialEq)]
pub enum Bad {
    /// There, but reading it failed. Leave it as it is.
    Unreadable(io::ErrorKind),
    /// Read, but not a list DiskLens wrote (garbage, empty, cut short).
    Invalid,
}

/// NotFound is a normal first run: an empty list.
fn parse_list<T: DeserializeOwned>(read: io::Result<Vec<u8>>) -> Result<Vec<T>, Bad> {
    match read {
        Ok(b) => serde_json::from_slice(&b).map_err(|_| Bad::Invalid),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(vec![]),
        Err(e) => Err(Bad::Unreadable(e.kind())),
    }
}

/// (year, month, day) in UTC.
fn ymd(ts: u64) -> (i64, i64, i64) {
    // Howard Hinnant's days -> civil date, as in app/history.rs but with the year.
    let z = (ts / 86_400) as i64 + 719_468;
    let (era, doe) = (z.div_euclid(146_097), z.rem_euclid(146_097));
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (yoe + era * 400 + (m <= 2) as i64, m, d)
}

/// Name for a broken file kept aside, e.g. history.broken-20261222.json, then -2, -3 if taken.
fn aside_name(stem: &str, ts: u64, exists: impl Fn(&str) -> bool) -> String {
    let (y, m, d) = ymd(ts);
    let base = format!("{stem}.broken-{y:04}{m:02}{d:02}");
    let mut name = format!("{base}.json");
    let mut n = 2;
    while exists(&name) {
        name = format!("{base}-{n}.json");
        n += 1;
    }
    name
}

/// Reads a list file. A broken one is renamed in the same folder (never deleted or replaced)
/// and gives an empty list plus its new path. Err: the file is there but left as it is.
fn open_list<T: DeserializeOwned>(path: &Path, ts: u64) -> Result<(Vec<T>, Option<PathBuf>), Bad> {
    match parse_list(fs::read(path)) {
        Ok(list) => Ok((list, None)),
        Err(Bad::Invalid) => {
            let stem = path.file_stem().and_then(|s| s.to_str()).unwrap_or("list");
            // Check first: rename would replace a file with the same name.
            let to = path.with_file_name(aside_name(stem, ts, |n| path.with_file_name(n).exists()));
            fs::rename(path, &to).map_err(|e| Bad::Unreadable(e.kind()))?;
            Ok((vec![], Some(to)))
        }
        Err(e) => Err(e),
    }
}

/// Writes a temp file and renames it, so a failed write never leaves the real file cut short.
fn write_json<T: serde::Serialize + ?Sized>(path: &Path, value: &T) {
    let tmp = path.with_extension("json.tmp");
    if let Ok(json) = serde_json::to_vec(value) {
        if fs::write(&tmp, json).is_ok() {
            let _ = fs::rename(tmp, path);
        }
    }
}

pub enum HistoryProblem {
    /// history.json was broken and now has this name; a new history started.
    MovedAside(PathBuf),
    /// history.json couldn't be read; nothing is saved until the next launch.
    NotSaving,
}

/// For the app at launch: may move a broken file aside and may block saving.
pub fn open() -> (Vec<Snapshot>, Option<HistoryProblem>) {
    match open_list(&file(), scan::now()) {
        Ok((history, moved)) => (history, moved.map(HistoryProblem::MovedAside)),
        Err(_) => {
            NO_SAVE.store(true, Ordering::Relaxed);
            (vec![], Some(HistoryProblem::NotSaving))
        }
    }
}

/// Read only, never moves or blocks anything (used by the tray hint).
pub fn load() -> Vec<Snapshot> {
    parse_list(fs::read(file())).unwrap_or_default()
}

/// False when history.json couldn't be read at launch: scans aren't saved this session.
pub fn saving() -> bool {
    !NO_SAVE.load(Ordering::Relaxed)
}

pub fn save(history: &[Snapshot]) {
    if NO_SAVE.load(Ordering::Relaxed) {
        return;
    }
    let start = history.len().saturating_sub(MAX_SNAPSHOTS);
    write_json(&file(), &history[start..]);
}

/// Missing fields (an older settings file) get their defaults.
#[derive(serde::Serialize, serde::Deserialize, Clone, Debug, PartialEq)]
#[serde(default)]
pub struct Settings {
    /// Alert when free space drops below this many GB (0 = off).
    pub threshold_gb: u64,
    /// Alert when a location grows by this many GB in about a week (0 = off).
    pub growth_gb: u64,
}

impl Default for Settings {
    fn default() -> Self {
        Settings { threshold_gb: 20, growth_gb: 5 }
    }
}

fn settings_file() -> PathBuf {
    file().with_file_name("settings.json")
}

pub fn load_settings() -> Settings {
    fs::read(settings_file()).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
}

pub fn save_settings(s: &Settings) {
    write_json(&settings_file(), s);
}

/// When a location was last named in a growth alert: the latest scan's time and its size then.
#[derive(serde::Serialize, serde::Deserialize, Clone, Copy, Debug, PartialEq)]
pub struct Alerted {
    pub ts: u64,
    pub bytes: u64,
}

fn alerts_file() -> PathBuf {
    file().with_file_name("alerts.json")
}

/// Location id to its last growth alert. Only our own memory of sent alerts: a missing or
/// broken file reads as empty and is replaced on the next save (at worst one repeat alert).
pub fn load_alerts() -> HashMap<String, Alerted> {
    fs::read(alerts_file()).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
}

pub fn save_alerts(a: &HashMap<String, Alerted>) {
    if let Ok(json) = serde_json::to_vec(a) {
        let _ = fs::write(alerts_file(), json);
    }
}

/// Lightweight free-space samples taken by the menu-bar monitor between full scans.
#[derive(serde::Serialize, serde::Deserialize, Clone, Copy)]
pub struct DiskSample {
    pub ts: u64,
    pub total: u64,
    pub free: u64,
}

const MAX_SAMPLES: usize = 20_000;

fn disk_log_file() -> PathBuf {
    file().with_file_name("disk_log.json")
}

pub fn load_disk_log() -> Vec<DiskSample> {
    parse_list(fs::read(disk_log_file())).unwrap_or_default()
}

pub fn append_disk_sample(s: DiskSample) {
    let f = disk_log_file();
    // Unreadable: keep the file and try again with the next sample. Broken: kept aside, a new log starts.
    let Ok((mut log, _)) = open_list::<DiskSample>(&f, s.ts) else { return };
    log.push(s);
    let start = log.len().saturating_sub(MAX_SAMPLES);
    write_json(&f, &log[start..]);
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 2026-12-22 12:00 UTC.
    const TS: u64 = 1_797_940_800;

    fn list(read: io::Result<&[u8]>) -> Result<Vec<DiskSample>, Bad> {
        parse_list(read.map(|b| b.to_vec()))
    }

    #[test]
    fn parse_list_outcomes() {
        assert_eq!(list(Err(io::ErrorKind::NotFound.into())).map(|l| l.len()), Ok(0));
        assert_eq!(list(Ok(b"[]")).map(|l| l.len()), Ok(0));
        assert_eq!(list(Ok(br#"[{"ts":1,"total":2,"free":3,"extra":4}]"#)).map(|l| l[0].free), Ok(3));
        for broken in [&b"not json"[..], b"", b"{}", br#"[{"ts":1,"total":2"#] {
            assert_eq!(list(Ok(broken)).map(|l| l.len()), Err(Bad::Invalid));
        }
        assert_eq!(list(Err(io::ErrorKind::PermissionDenied.into())).map(|l| l.len()), Err(Bad::Unreadable(io::ErrorKind::PermissionDenied)));
        assert_eq!(list(Err(io::ErrorKind::Other.into())).map(|l| l.len()), Err(Bad::Unreadable(io::ErrorKind::Other)));
    }

    #[test]
    fn aside_names() {
        assert_eq!(ymd(TS), (2026, 12, 22));
        assert_eq!(ymd(0), (1970, 1, 1));
        assert_eq!(ymd(951_782_400), (2000, 2, 29));
        assert_eq!(aside_name("history", TS, |_| false), "history.broken-20261222.json");
        let taken = ["history.broken-20261222.json", "history.broken-20261222-2.json"];
        assert_eq!(aside_name("history", TS, |n| taken.contains(&n)), "history.broken-20261222-3.json");
        assert_eq!(aside_name("disk_log", 951_782_400, |_| false), "disk_log.broken-20000229.json");
    }

    #[test]
    fn settings_from_old_and_new_files() {
        let read = |j: &str| serde_json::from_str::<Settings>(j).unwrap();
        assert_eq!(read(r#"{"threshold_gb":20}"#), Settings { threshold_gb: 20, growth_gb: 5 });
        assert_eq!(read(r#"{"threshold_gb":0}"#), Settings { threshold_gb: 0, growth_gb: 5 });
        assert_eq!(read("{}"), Settings::default());
        assert_eq!(read(r#"{"threshold_gb":10,"growth_gb":0}"#), Settings { threshold_gb: 10, growth_gb: 0 });
        let s = Settings { threshold_gb: 30, growth_gb: 2 };
        assert_eq!(read(&serde_json::to_string(&s).unwrap()), s);
    }

    /// A fresh folder under the system temp dir, removed when dropped.
    struct Tmp(PathBuf);
    impl Tmp {
        fn new(name: &str) -> Tmp {
            let d = std::env::temp_dir().join(format!("disklens-test-{}-{name}", std::process::id()));
            let _ = fs::remove_dir_all(&d);
            fs::create_dir_all(&d).unwrap();
            Tmp(d)
        }
    }
    impl Drop for Tmp {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn broken_file_is_moved_aside_unchanged() {
        let t = Tmp::new("broken");
        let f = t.0.join("history.json");
        fs::write(&f, b"not json").unwrap();
        fs::write(t.0.join("history.broken-20261222.json"), b"older").unwrap();
        let (h, moved) = open_list::<Snapshot>(&f, TS).unwrap();
        assert!(h.is_empty());
        let moved = moved.unwrap();
        assert_eq!(moved, t.0.join("history.broken-20261222-2.json"));
        assert_eq!(fs::read(&moved).unwrap(), b"not json");
        assert_eq!(fs::read(t.0.join("history.broken-20261222.json")).unwrap(), b"older");
        assert!(!f.exists());
        // A new history can be written; the kept file stays.
        write_json(&f, &[Snapshot { ts: 5, ..Default::default() }]);
        assert_eq!(open_list::<Snapshot>(&f, TS).unwrap().0[0].ts, 5);
        assert_eq!(fs::read(&moved).unwrap(), b"not json");
    }

    #[test]
    fn settings_written_whole() {
        let t = Tmp::new("settings");
        let f = t.0.join("settings.json");
        fs::write(&f, br#"{"threshold_gb":20,"growth_gb":5}"#).unwrap();
        let s = Settings { threshold_gb: 0, growth_gb: 0 };
        write_json(&f, &s);
        assert_eq!(serde_json::from_slice::<Settings>(&fs::read(&f).unwrap()).unwrap(), s);
        // No temp file is left next to it.
        assert_eq!(fs::read_dir(&t.0).unwrap().count(), 1);
    }

    #[test]
    fn missing_or_good_file_is_not_moved() {
        let t = Tmp::new("ok");
        let f = t.0.join("history.json");
        assert_eq!(open_list::<Snapshot>(&f, TS).map(|(h, m)| (h.len(), m)), Ok((0, None)));
        fs::write(&f, b"[]").unwrap();
        assert_eq!(open_list::<Snapshot>(&f, TS).map(|(h, m)| (h.len(), m)), Ok((0, None)));
        assert_eq!(fs::read_dir(&t.0).unwrap().count(), 1);
    }

    #[test]
    fn unreadable_file_is_left_alone() {
        use std::os::unix::fs::PermissionsExt;
        let t = Tmp::new("unreadable");
        // A folder in its place.
        let f = t.0.join("history.json");
        fs::create_dir(&f).unwrap();
        assert!(matches!(open_list::<Snapshot>(&f, TS), Err(Bad::Unreadable(_))));
        assert!(f.is_dir());
        // A file without read permission.
        let f = t.0.join("disk_log.json");
        fs::write(&f, b"[]").unwrap();
        fs::set_permissions(&f, fs::Permissions::from_mode(0o000)).unwrap();
        let before = fs::metadata(&f).unwrap();
        // Root can read anything; nothing to test then.
        if fs::read(&f).is_err() {
            assert_eq!(open_list::<DiskSample>(&f, TS).map(|(l, _)| l.len()), Err(Bad::Unreadable(io::ErrorKind::PermissionDenied)));
            let after = fs::metadata(&f).unwrap();
            assert_eq!((after.modified().unwrap(), after.permissions().mode(), after.len()), (before.modified().unwrap(), before.permissions().mode(), before.len()));
        }
        fs::set_permissions(&f, fs::Permissions::from_mode(0o644)).unwrap();
        assert_eq!(fs::read_dir(&t.0).unwrap().count(), 2);
    }
}
