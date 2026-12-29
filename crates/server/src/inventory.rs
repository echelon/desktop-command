use crate::{
    api::{Published, Target},
    automation::{self, Group},
    capture::Job,
    mac::{self, App, WindowInfo},
    tmux::Pane,
};
use command_core::{Item, Kind, Space};
use std::collections::HashMap;

pub struct Inventory {
    pub data: Published,
    pub jobs: Vec<Job>,
    terminals: HashMap<String, (usize, u32)>,
}

impl Inventory {
    pub fn read(
        apps: &[App],
        windows: &[WindowInfo],
        spaces: Vec<Space>,
        front: i32,
        current: u64,
        now: u64,
    ) -> Self {
        let mut inventory = Self {
            data: Published::default(),
            jobs: vec![],
            terminals: HashMap::new(),
        };
        let state = &mut inventory.data.snapshot;
        state.current = current;
        state.sampled = now;
        state.spaces = spaces;
        let trusted = mac::trusted();
        if !trusted {
            state
                .notices
                .push("Enable Accessibility for individual window controls".into());
        }
        let mut counts = HashMap::new();
        for w in windows {
            *counts.entry(w.pid).or_insert(0usize) += 1;
            if !w.minimized {
                for space in &mut state.spaces {
                    if w.spaces.contains(&space.id)
                        && !space.apps.contains(&w.app)
                        && apps.iter().any(|a| a.pid == w.pid && !a.hidden)
                    {
                        space.apps.push(w.app.clone());
                    }
                }
            }
        }
        for app in apps {
            let n = counts.get(&app.pid).copied().unwrap_or_default();
            if !app.regular && n == 0 {
                continue;
            }
            let key = app.id();
            let mut parent = Item {
                id: key.clone(),
                kind: Kind::App,
                app: app.name.clone(),
                title: app.name.clone(),
                detail: format!(
                    "{} window{}{}",
                    n,
                    if n == 1 { "" } else { "s" },
                    if app.hidden { " · Hidden" } else { "" }
                ),
                focused: app.pid == front,
                can_focus: true,
                can_close: app.can_quit(),
                ..Default::default()
            };
            let mut first_visible = true;
            let mut first_preview = true;
            for w in windows.iter().filter(|w| w.pid == app.pid) {
                let visible = w.visible && !app.hidden && !w.minimized;
                let focused = parent.focused && visible && first_visible;
                first_visible &= !visible;
                let id = format!("w:{key}:{}", w.id);
                let item = Item {
                    id: id.clone(),
                    kind: Kind::Window,
                    parent: Some(key.clone()),
                    app: app.name.clone(),
                    title: w.title.clone().unwrap_or_else(|| app.name.clone()),
                    detail: if w.minimized {
                        "Minimized"
                    } else if app.hidden {
                        "Hidden"
                    } else {
                        "Window"
                    }
                    .into(),
                    visible,
                    focused,
                    spaces: w.spaces.clone(),
                    can_focus: trusted,
                    can_close: trusted,
                    ..Default::default()
                };
                parent.visible |= visible;
                parent.spaces.extend(&w.spaces);
                if !w.minimized && !app.hidden {
                    let mut recipients = vec![(id.clone(), String::new())];
                    if first_preview {
                        recipients.push((key.clone(), String::new()));
                        first_preview = false
                    }
                    inventory.jobs.push(Job {
                        window: w.id,
                        pid: app.pid,
                        recipients,
                    });
                }
                inventory
                    .data
                    .targets
                    .insert(id, Target::Window(app.clone(), w.id));
                state.items.push(item);
            }
            parent.spaces.sort_unstable();
            parent.spaces.dedup();
            inventory.data.targets.insert(key, Target::App(app.clone()));
            state.items.push(parent);
        }
        inventory
    }

    pub fn add_groups(
        &mut self,
        app: &App,
        groups: &[Group],
        windows: &[WindowInfo],
        firefox: Option<&str>,
        fresh: bool,
    ) {
        let indexed = firefox == Some("index");
        let accessible = indexed && mac::trusted();
        let available: Vec<_> = windows.iter().filter(|w| w.pid == app.pid).collect();
        for group in groups {
            let window = automation::matching(group, &available);
            let parent = window.and_then(|w| {
                let wid = format!("w:{}:{}", app.id(), w.id);
                self.data.snapshot.items.iter().position(|i| i.id == wid)
            });
            for tab in &group.tabs {
                let kind = tab.kind(app);
                let url = tab.url.clone().unwrap_or_default();
                let id = tab_id(app, firefox, &tab.id, &url);
                let p = parent.map(|ix| &self.data.snapshot.items[ix]);
                let title = tab
                    .title
                    .clone()
                    .filter(|t| !t.is_empty())
                    .unwrap_or_else(|| {
                        if !url.is_empty() {
                            url.clone()
                        } else {
                            app.name.clone()
                        }
                    });
                let mut item = Item {
                    id: id.clone(),
                    kind,
                    parent: Some(p.map_or_else(|| app.id(), |x| x.id.clone())),
                    app: app.name.clone(),
                    title,
                    url: url.clone(),
                    command: tab.command.clone(),
                    cwd: tab.cwd.clone(),
                    detail: tab.tty.clone(),
                    spaces: p.map(|x| x.spaces.clone()).unwrap_or_default(),
                    focused: tab.selected && p.is_some_and(|x| x.focused),
                    visible: (tab.selected || tab.showing) && p.is_some_and(|x| x.visible),
                    can_focus: !indexed || (accessible && tab.control.is_some()),
                    can_close: !indexed || (accessible && tab.control.is_some()),
                    ..Default::default()
                };
                item.times.used = tab.used;
                if let Some(w) = window {
                    let title_matches = !group.name.is_empty()
                        && w.title.as_ref().is_some_and(|t| t.contains(&group.name));
                    if tab.selected
                        && ((firefox.is_none() && (fresh || title_matches))
                            || (indexed && title_matches))
                    {
                        self.add_recipient(w.id, &item);
                    }
                }
                if !tab.tty.is_empty() {
                    self.terminals.insert(
                        tab.tty.clone(),
                        (self.data.snapshot.items.len(), window.map_or(0, |w| w.id)),
                    );
                }
                let target = if indexed {
                    let Some(target) = tab.control.as_ref().filter(|_| accessible) else {
                        item.detail = if accessible {
                            "Firefox could not identify this tab · Refresh on its Space or connect the extension"
                        } else {
                            "Enable Accessibility or connect the Firefox extension for tab controls"
                        }.into();
                        self.data.snapshot.items.push(item);
                        continue;
                    };
                    Target::FirefoxTab(app.clone(), target.clone())
                } else if let Some(key) = firefox {
                    Target::Firefox(key.into(), tab.id.clone(), url)
                } else {
                    Target::Script(app.clone(), tab.id.clone(), url)
                };
                self.data.targets.insert(id, target);
                self.data.snapshot.items.push(item);
            }
        }
    }

    fn add_recipient(&mut self, window: u32, item: &Item) {
        if let Some(job) = self.jobs.iter_mut().find(|j| j.window == window) {
            job.recipients.push((item.id.clone(), item.url.clone()));
        }
    }

    pub fn add_panes(&mut self, panes: &[Pane]) {
        for pane in panes {
            let host = pane
                .clients
                .iter()
                .filter_map(|tty| self.terminals.get(tty))
                .map(|&(ix, w)| (&self.data.snapshot.items[ix], w))
                .max_by_key(|(t, _)| (t.focused, t.visible));
            let terminal = host
                .and_then(|(item, _)| self.data.targets.get(&item.id))
                .cloned()
                .zip(host.map(|(item, _)| item.detail.clone()))
                .map(|(target, tty)| (Box::new(target), tty));
            let mut item = Item {
                id: pane.id(),
                kind: Kind::Pane,
                parent: host.map(|(i, _)| i.id.clone()),
                app: host.map_or_else(|| "tmux".into(), |(i, _)| i.app.clone()),
                title: format!("{}  ·  {}  ·  {}", pane.command, pane.name, pane.label()),
                detail: pane.title.clone(),
                cwd: pane.cwd.clone(),
                command: pane.command.clone(),
                spaces: host.map(|(i, _)| i.spaces.clone()).unwrap_or_default(),
                focused: pane.active && host.is_some_and(|(i, _)| i.focused),
                visible: pane.showing && host.is_some_and(|(i, _)| i.visible),
                can_focus: terminal.is_some(),
                can_close: true,
                ..Default::default()
            };
            item.times.changed = Some(pane.activity.saturating_mul(1000));
            if let Some((t, w)) = host {
                if pane.active
                    && self
                        .jobs
                        .iter()
                        .any(|j| j.window == w && j.recipients.iter().any(|(key, _)| *key == t.id))
                {
                    self.add_recipient(w, &item)
                }
            }
            self.data
                .targets
                .insert(item.id.clone(), Target::Pane(pane.clone(), terminal));
            self.data.snapshot.items.push(item);
        }
    }
}

pub fn tab_id(app: &App, firefox: Option<&str>, id: &str, url: &str) -> String {
    // Guard destructive requests across URL changes, especially Safari's positional IDs.
    use std::hash::{DefaultHasher, Hash, Hasher};
    let mut hash = DefaultHasher::new();
    url.hash(&mut hash);
    format!(
        "t:{}:{}:{}:{:x}",
        app.id(),
        firefox.unwrap_or("native"),
        id,
        hash.finish()
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{automation::Tab, mac::CgRect};
    use command_core::search::{Index, View};

    #[test]
    fn same_tab_id_and_url_in_two_browsers_stay_distinct() {
        let mut inv = Inventory {
            data: Published::default(),
            jobs: vec![],
            terminals: HashMap::new(),
        };
        for (pid, bundle, name, profile) in [
            (11, "com.google.Chrome", "Google Chrome", None),
            (22, "org.mozilla.firefox", "Firefox", Some("profile")),
        ] {
            let app = App {
                pid,
                bundle: bundle.into(),
                name: name.into(),
                regular: true,
                hidden: false,
                start: 5,
            };
            let id = pid as u32;
            let wid = format!("w:{}:{}", app.id(), id);
            let w = WindowInfo {
                id,
                pid,
                app: name.into(),
                title: Some("Rust".into()),
                bounds: CgRect::default(),
                spaces: vec![pid as u64],
                visible: true,
                minimized: false,
            };
            inv.data.snapshot.items.push(Item {
                id: wid.clone(),
                kind: Kind::Window,
                spaces: w.spaces.clone(),
                ..Default::default()
            });
            let group = Group {
                window: None,
                name: "Rust".into(),
                bounds: None,
                tabs: vec![Tab {
                    id: "7".into(),
                    title: Some("Rust".into()),
                    url: Some("https://example.org/".into()),
                    selected: true,
                    ..Default::default()
                }],
            };
            inv.add_groups(&app, &[group], &[w], profile, true);
            let child = inv.data.snapshot.items.last().unwrap();
            assert_eq!(child.parent, Some(wid));
            assert_eq!(child.spaces, [pid as u64]);
            assert_eq!(child.app, name);
        }
        let snapshot = &inv.data.snapshot;
        let index = Index::new(snapshot);
        assert_eq!(index.results(snapshot, View::Duplicates, "", None).len(), 2);
        assert_eq!(index.results(snapshot, View::Tabs, "chrome", None), [1]);
        assert_eq!(index.results(snapshot, View::Tabs, "firefox", None), [3]);
        assert_ne!(snapshot.items[1].id, snapshot.items[3].id);
        assert!(matches!(
            &inv.data.targets[&snapshot.items[1].id],
            Target::Script(..)
        ));
        assert!(matches!(
            &inv.data.targets[&snapshot.items[3].id],
            Target::Firefox(..)
        ));
    }
}
