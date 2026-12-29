//! Read-only Firefox fallback inspired by mac-spaces-labels. Read the current
//! entry of each open tab in live profiles only. Never use a saved tab index
//! for actions. No history, form values or browser storage in our snapshot.
use crate::{
    automation::{Group, Tab},
    mac::CgRect,
};
use serde::Deserialize;
use std::{
    collections::HashMap,
    fs,
    os::fd::AsRawFd,
    path::{Path, PathBuf},
    time::SystemTime,
};

#[derive(Default)]
pub struct Index {
    profiles: HashMap<PathBuf, (SystemTime, Vec<Group>)>,
}

#[derive(Deserialize)]
struct Open {
    windows: Vec<Window>,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Window {
    tabs: Vec<Saved>,
    selected: Option<usize>,
    screen_x: Option<f64>,
    screen_y: Option<f64>,
    width: Option<f64>,
    height: Option<f64>,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Saved {
    #[serde(default)]
    entries: Vec<Page>,
    index: Option<usize>,
    last_accessed: Option<TimeValue>,
}
#[derive(Deserialize)]
#[serde(untagged)]
enum TimeValue {
    Ms(u64),
    Decimal(f64),
}
#[derive(Deserialize)]
struct Page {
    url: Option<String>,
    title: Option<String>,
}

fn live_pid(profile: &Path) -> Option<i32> {
    let file = fs::File::open(profile.join(".parentlock")).ok()?;
    // F_GETLK only asks who owns the existing profile lock. It never takes it.
    let mut lock = libc::flock {
        l_start: 0,
        l_len: 0,
        l_pid: 0,
        l_type: libc::F_WRLCK,
        l_whence: libc::SEEK_SET as i16,
    };
    let status = unsafe { libc::fcntl(file.as_raw_fd(), libc::F_GETLK, &mut lock) };
    (status == 0 && lock.l_type != libc::F_UNLCK && lock.l_pid > 0).then_some(lock.l_pid)
}

impl Index {
    pub fn scan(&mut self, pids: Vec<i32>) -> HashMap<i32, Vec<Group>> {
        let mut results = HashMap::new();
        let Some(home) = std::env::var_os("HOME") else {
            return results;
        };
        let root = PathBuf::from(home).join("Library/Application Support/Firefox/Profiles");
        let Ok(dirs) = fs::read_dir(root) else {
            return results;
        };
        for profile in dirs.flatten() {
            let Some(pid) = live_pid(&profile.path()).filter(|p| pids.contains(p)) else {
                continue;
            };
            let path = profile.path().join("sessionstore-backups/recovery.jsonlz4");
            let Ok(meta) = path.metadata() else { continue };
            let Ok(modified) = meta.modified() else {
                continue;
            };
            if meta.len() > 32 * 1024 * 1024 {
                continue;
            }
            if !self
                .profiles
                .get(&path)
                .is_some_and(|(at, _)| *at == modified)
            {
                if let Some(windows) = fs::read(&path).ok().and_then(|b| decode(&b)) {
                    self.profiles.insert(path.clone(), (modified, windows));
                }
            }
            if let Some((_, groups)) = self.profiles.get(&path) {
                results.insert(pid, groups.clone());
            }
        }
        results
    }
}

fn decode(bytes: &[u8]) -> Option<Vec<Group>> {
    if !bytes.starts_with(b"mozLz40\0") || bytes.len() < 12 {
        return None;
    }
    let size = u32::from_le_bytes(bytes[8..12].try_into().ok()?) as usize;
    if size > 96 * 1024 * 1024 {
        return None;
    }
    let json = lz4_flex::block::decompress(&bytes[12..], size).ok()?;
    parse(&json)
}

fn parse(json: &[u8]) -> Option<Vec<Group>> {
    let parsed: Open = serde_json::from_slice(json).ok()?;
    Some(
        parsed
            .windows
            .into_iter()
            .enumerate()
            .map(|(wi, w)| {
                let mut group = Group::default();
                if let (Some(x), Some(y), Some(width), Some(height)) =
                    (w.screen_x, w.screen_y, w.width, w.height)
                {
                    group.bounds = Some(CgRect {
                        x,
                        y,
                        width,
                        height,
                    });
                }
                for (i, tab) in w.tabs.into_iter().enumerate() {
                    let j = tab.index.unwrap_or(tab.entries.len()).saturating_sub(1);
                    let Some(page) = tab.entries.into_iter().nth(j) else {
                        continue;
                    };
                    let selected = Some(i + 1) == w.selected;
                    if selected {
                        group.name = page.title.clone().unwrap_or_default()
                    }
                    group.tabs.push(Tab {
                        id: format!("read/{wi}/{i}"),
                        title: page.title,
                        url: page.url,
                        selected,
                        used: tab.last_accessed.map(|t| match t {
                            TimeValue::Ms(t) => t,
                            TimeValue::Decimal(t) => t as u64,
                        }),
                        ..Default::default()
                    });
                }
                group
            })
            .collect(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_current_entries() {
        let groups=parse(br#"{"windows":[{"selected":1,"tabs":[{"entries":[{"url":"old"},{"url":"open"}],"index":2,"lastAccessed":54.5}]}],"closedWindows":[{}]}"#).unwrap();
        assert_eq!(groups[0].tabs.len(), 1);
        assert_eq!(groups[0].tabs[0].url.as_deref(), Some("open"));
        assert_eq!(groups[0].tabs[0].used, Some(54));
        assert!(decode(b"mozLz40\0\xff\xff\xff\xff").is_none());
    }
}
