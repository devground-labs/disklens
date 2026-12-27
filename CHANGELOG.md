# Changelog

What's new in each version of DiskLens.

## 0.3.0 (December 27, 2026)

### New
- **Search finds apps.** Type an app name like "zoom" to see every place it keeps files, not just locations with that name.
- **What to clear first.** With nothing selected, the side panel lists the biggest things you can clear, largest first. Click one to jump to it.
- **What's growing.** Inside a location, each folder shows how much it grew or shrank since about a week ago. You can sort by growth.
- **Growth alerts.** The menu-bar icon tells you when one place grows fast, for example "Xcode DerivedData grew 8 GB in the last 7 days". Pick the amount or turn it off in the menu.

### Fixed
- Clicking a row's name now selects the row.
- Folders that DiskLens couldn't read before you gave it Full Disk Access no longer show as fake growth.
- The "Space freed" list on History shows your 8 latest cleanups instead of a very long list.
- DiskLens checks free space less often, so it does less work while open.
- If your scan history file is damaged or can't be read, DiskLens no longer writes over it. A damaged file is kept under a new name, and DiskLens tells you.
- The 7-day numbers and "Change since last scan" no longer count folders DiskLens couldn't read before as growth.

## 0.2.0 (October 28, 2026)

### New
- **AI Storage page.** Shows local AI models, coding-assistant data and AI caches, with their size and how to remove them.
- A link in the README to send feedback.

### Changed
- The download is now always named `DiskLens.dmg`, so the download link never goes stale.

## 0.1.0 (October 21, 2026)

First release.

- See what's filling your disk, split into clear categories.
- 40+ known locations, each marked "Safe to clear", "Check first", "Your files" or "Leave to macOS".
- Flags leftovers from apps you've uninstalled, and installers you no longer need.
- History of used space over time.
- Free space in the menu bar, with an alert when it runs low.
- Explorer to browse any folder by size.
- DiskLens never deletes anything.
