//! Firefox metadata fallback inspired by mac-spaces-labels. Read the current
//! entry of each open tab in live profiles only. Never use a saved tab index
//! for actions. No history, form values or browser storage in our snapshot.
use crate::{
    automation::{Group, Tab},
    mac::{
        self,
        firefox::{Live, Target},
        CgRect, WindowInfo,
    },
};
use serde::Deserialize;
use std::{
    collections::HashMap,
    fs,
    hash::{DefaultHasher, Hash, Hasher},
    os::fd::AsRawFd,
    path::{Path, PathBuf},
    time::SystemTime,
};

pub struct Scan {
    pub pids: Vec<i32>,
    pub windows: Vec<WindowInfo>,
}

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
    pub fn scan(&mut self, Scan { pids, windows }: Scan) -> HashMap<i32, Vec<Group>> {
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
            let mut previous = None;
            if !self
                .profiles
                .get(&path)
                .is_some_and(|(at, _)| *at == modified)
            {
                if let Some(windows) = fs::read(&path).ok().and_then(|b| decode(&b)) {
                    previous = self.profiles.insert(path.clone(), (modified, windows));
                }
            }
            if let Some((_, groups)) = self.profiles.get_mut(&path) {
                let available: Vec<_> = windows.iter().filter(|w| w.pid == pid).collect();
                associate(groups, &available);
                let trusted = mac::trusted();
                for group in groups.iter_mut() {
                    let Some(wid) = group.window.filter(|_| trusted) else {
                        for tab in &mut group.tabs {
                            tab.control = None
                        }
                        continue;
                    };
                    // AXWindows often omits windows on other Spaces. Do not
                    // switch Spaces to collect metadata.
                    let live = mac::firefox::tabs(
                        pid,
                        wid,
                        group.tabs.iter().filter_map(|t| t.control.as_ref()),
                    );
                    if let Some(old) = previous
                        .as_ref()
                        .and_then(|(_, groups)| groups.iter().find(|g| g.window == Some(wid)))
                    {
                        inherit(group, old);
                    }
                    bind(group, wid, live.as_deref());
                }
                // Closing the last tab also removes its window. A stale group
                // must never migrate to another window with the same title.
                let open = groups
                    .iter()
                    .filter(|g| {
                        g.window
                            .is_none_or(|id| available.iter().any(|w| w.id == id))
                    })
                    .cloned()
                    .collect();
                results.insert(pid, open);
            }
        }
        results
    }
}

// Two windows frequently have the same active title. Prefer a matching
// frame in that case, even if the recovery file still names the previous tab.
// Never assign two saved windows to the same set of live controls.
fn associate(groups: &mut [Group], windows: &[&WindowInfo]) {
    let mut counts = HashMap::new();
    for group in groups.iter_mut() {
        if let Some(id) = group.window {
            *counts.entry(id).or_insert(0) += 1;
            continue;
        }
        let mut best = 0;
        let mut id = None;
        for w in windows {
            let mut score = 0;
            if group.bounds.is_some_and(|b| {
                let a = w.bounds;
                (a.x - b.x).abs()
                    + (a.y - b.y).abs()
                    + (a.width - b.width).abs()
                    + (a.height - b.height).abs()
                    < 12.
            }) {
                score += 4
            }
            if let Some(title) = &w.title {
                let matches = |t: &str| {
                    !t.is_empty()
                        && (title == t
                            || title.strip_prefix(t).is_some_and(|s| s.starts_with(" — ")))
                };
                if matches(&group.name) {
                    score += 2
                } else if group
                    .tabs
                    .iter()
                    .any(|t| t.title.as_deref().is_some_and(matches))
                {
                    score += 1
                }
            }
            if score > best {
                best = score;
                id = Some(w.id);
            } else if score == best {
                id = None
            }
        }
        group.window = id;
        if let Some(w) = id {
            *counts.entry(w).or_insert(0) += 1
        }
    }
    for group in groups {
        if group.window.is_some_and(|id| counts[&id] > 1) {
            group.window = None
        }
    }
}

// A recovery rewrite can renumber every saved tab, including off-Space
// windows. Carry over identity only on a unique title and URL match.
fn inherit(group: &mut Group, old: &Group) {
    let mut known = HashMap::new();
    for t in &old.tabs {
        known
            .entry((&t.title, &t.url))
            .and_modify(|v| *v = None)
            .or_insert(Some(t));
    }
    let mut counts = HashMap::new();
    for t in &group.tabs {
        *counts.entry(t.title.clone()).or_insert(0) += 1;
    }
    for t in &mut group.tabs {
        if counts[&t.title] != 1 {
            continue;
        }
        if let Some(Some(prev)) = known.get(&(&t.title, &t.url)) {
            if prev.control.is_some() {
                t.id.clone_from(&prev.id);
                t.control.clone_from(&prev.control);
            }
        }
    }
}

fn bind(group: &mut Group, window: u32, live: Option<&[Live]>) {
    // AX exposes titles, not URLs. Different URLs with identical titles
    // require Firefox's extension to disambiguate. Identical duplicates can
    // still be addressed independently by their live tab controls.
    let mut saved = HashMap::new();
    for tab in &group.tabs {
        if let Some(title) = &tab.title {
            let (url, n, same) = saved
                .entry(title.clone())
                .or_insert_with(|| (tab.url.clone(), 0, true));
            *n += 1;
            *same &= *url == tab.url;
        }
    }
    let mut by_title: HashMap<&str, (usize, Vec<&Live>)> = HashMap::new();
    if let Some(live) = live {
        for t in live.iter().rev() {
            let (count, tabs) = by_title.entry(&t.title).or_default();
            *count += 1;
            tabs.push(t);
            if t.selected {
                group.name = t.title.clone()
            }
        }
    }
    group.tabs.retain_mut(|tab| {
        let Some(title) = tab.title.as_deref().filter(|s| !s.is_empty()) else {
            return true;
        };
        let (_, n, same_url) = saved[title];
        let previous = tab.control.take().filter(|t| t.window == window);
        let mut key = previous.as_ref().and_then(|t| t.key);
        if live.is_some() {
            tab.selected = false;
            let Some((found, matches)) = by_title.get_mut(title) else {
                // A previously bound control has disappeared. Don't restore it
                // from the same cached recovery file after Close.
                return previous.is_none();
            };
            if !same_url || *found > n {
                return true;
            }
            let Some(current) = matches.pop() else {
                return false;
            };
            key = Some(current.key);
            tab.selected = current.selected;
        } else if !same_url || (n != 1 && key.is_none()) {
            return true;
        }
        // Keep a pending off-Space request addressable when its strip first
        // appears. Never recycle an observed control ID for a replacement.
        if n > 1
            || previous.is_none()
            || previous
                .as_ref()
                .is_some_and(|p| p.key.is_some() && p.key != key)
        {
            let mut hash = DefaultHasher::new();
            title.hash(&mut hash);
            key.hash(&mut hash);
            tab.id = format!("window/{window}/{:x}", hash.finish());
        }
        tab.control = Some(Target {
            window,
            title: title.to_owned(),
            key,
        });
        true
    });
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

    fn saved(title: &str, url: &str) -> Tab {
        Tab {
            title: Some(title.into()),
            url: Some(url.into()),
            ..Default::default()
        }
    }

    fn live(title: &str, key: usize, selected: bool) -> Live {
        Live {
            title: title.into(),
            key,
            selected,
        }
    }

    #[test]
    fn one_window_per_frame_even_with_shared_titles() {
        let win = |id, x| WindowInfo {
            id,
            pid: 1,
            app: "Firefox".into(),
            title: Some("Same — Mozilla Firefox".into()),
            bounds: CgRect {
                x,
                ..Default::default()
            },
            visible: true,
            minimized: false,
            spaces: vec![],
        };
        let a = win(10, 20.);
        let b = win(20, 90.);
        let mut groups = [
            Group {
                name: "Same".into(),
                bounds: Some(b.bounds),
                ..Default::default()
            },
            Group {
                name: "Same".into(),
                bounds: Some(a.bounds),
                ..Default::default()
            },
        ];
        associate(&mut groups, &[&a, &b]);
        assert_eq!(groups[0].window, Some(20));
        assert_eq!(groups[1].window, Some(10));
        let mut tie = Group {
            name: "Same".into(),
            ..Default::default()
        };
        associate(std::slice::from_mut(&mut tie), &[&a, &b]);
        assert_eq!(tie.window, None);
    }

    #[test]
    fn follow_live_selection_and_drop_closed_tabs_across_recovery_updates() {
        let mut g = Group {
            tabs: vec![saved("A", "one"), saved("B", "two")],
            ..Default::default()
        };
        bind(&mut g, 42, None);
        let id = g.tabs[1].id.clone();
        bind(
            &mut g,
            42,
            Some(&[live("B", 22, true), live("A", 11, false)]),
        );
        assert_eq!(g.tabs[1].id, id);
        assert!(g.tabs[1].selected);
        assert_eq!(g.tabs[1].control.as_ref().unwrap().key, Some(22));
        let mut updated = Group {
            tabs: vec![saved("B", "two")],
            ..Default::default()
        };
        inherit(&mut updated, &g);
        bind(&mut updated, 42, Some(&[live("B", 22, true)]));
        assert_eq!(updated.tabs[0].id, id);
        bind(&mut updated, 42, Some(&[live("B", 33, true)]));
        assert_ne!(updated.tabs[0].id, id);
        bind(&mut g, 42, Some(&[live("A", 11, true)]));
        assert_eq!(g.tabs.len(), 1);
        assert_eq!(g.name, "A");
    }

    #[test]
    fn ambiguous_titles_do_not_bind_by_position() {
        let mut g = Group {
            tabs: vec![saved("Same", "one"), saved("Same", "two")],
            ..Default::default()
        };
        let controls = [live("Same", 11, true), live("Same", 22, false)];
        bind(&mut g, 42, None);
        assert!(g.tabs.iter().all(|t| t.control.is_none()));
        bind(&mut g, 42, Some(&controls));
        assert!(g.tabs.iter().all(|t| t.control.is_none()));
        g.tabs[1].url = Some("one".into());
        bind(&mut g, 42, Some(&controls));
        assert!(g.tabs.iter().all(|t| t.control.is_some()));
        assert_ne!(g.tabs[0].id, g.tabs[1].id);
        let remaining = g.tabs[1].id.clone();
        bind(&mut g, 42, Some(&[live("Same", 22, true)]));
        assert_eq!(g.tabs.len(), 1);
        assert_eq!(g.tabs[0].id, remaining);
    }

    #[test]
    fn a_new_duplicate_cannot_inherit_another_tabs_control() {
        let mut old = Group {
            tabs: vec![saved("A", "one")],
            ..Default::default()
        };
        bind(&mut old, 42, Some(&[live("A", 11, true)]));
        let mut new = Group {
            tabs: vec![saved("A", "one"), saved("A", "one")],
            ..Default::default()
        };
        inherit(&mut new, &old);
        bind(&mut new, 42, None);
        assert!(new.tabs.iter().all(|t| t.control.is_none()));
    }
}
