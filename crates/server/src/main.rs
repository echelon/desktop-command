mod api;
mod automation;
mod capture;
mod firefox;
mod firefox_index;
mod inventory;
mod mac;
mod storage;
mod tmux;
mod tracking;
mod worker;

use anyhow::Result;
use api::Hub;
use command_core::{now, root, Snapshot, Space};
use inventory::{tab_id, Inventory};
use std::{
    collections::HashMap,
    sync::atomic::Ordering,
    time::{Duration, Instant},
};
use worker::Worker;

struct Source {
    at: Instant,
    groups: Vec<automation::Group>,
    failed: bool,
}

struct Collector {
    hub: Hub,
    tracker: tracking::Tracker,
    scripts: Worker<mac::App, (mac::App, Result<Vec<automation::Group>>)>,
    sources: HashMap<String, Source>,
    fallback: Worker<firefox_index::Scan, HashMap<i32, Vec<automation::Group>>>,
    fallback_at: Instant,
    fallback_groups: HashMap<i32, Vec<automation::Group>>,
    mux: Worker<(), Result<Vec<tmux::Pane>>>,
    mux_at: Instant,
    panes: Vec<tmux::Pane>,
    shots: Worker<capture::Job, (capture::Job, Option<Vec<u8>>)>,
    attempted: HashMap<String, Instant>,
    shot_at: Instant,
    can_capture: bool,
    extension_capture: bool,
    automate: bool,
    last_saved: Instant,
    last_pruned: Instant,
    last_scan: Instant,
    front: i32,
    current: u64,
    force_at: Option<Instant>,
}

fn ago() -> Instant {
    Instant::now() - Duration::from_secs(3600)
}

impl Collector {
    fn new(hub: Hub, automate: bool, allow_capture: bool) -> Self {
        Self {
            tracker: tracking::Tracker::new(&hub.data.read().unwrap().snapshot),
            hub: hub.clone(),
            scripts: Worker::new("apple-events", automation::scan),
            sources: HashMap::new(),
            fallback: {
                let mut index = firefox_index::Index::default();
                Worker::new("firefox-index", move |pids| index.scan(pids))
            },
            fallback_at: ago(),
            fallback_groups: HashMap::new(),
            mux: Worker::new("tmux", tmux::scan),
            mux_at: ago(),
            panes: vec![],
            shots: Worker::new("previews", capture::capture),
            attempted: HashMap::new(),
            shot_at: ago(),
            can_capture: allow_capture && mac::capture_access(),
            extension_capture: allow_capture,
            automate,
            last_saved: Instant::now(),
            last_pruned: Instant::now(),
            last_scan: ago(),
            front: 0,
            current: 0,
            force_at: None,
        }
    }

    fn tick(&mut self) {
        let current = mac::active();
        let front = mac::front();
        let idle = mac::idle();
        let space_changed = self.current != current;
        let switched = front != self.front || space_changed;
        if self.hub.refresh.swap(false, Ordering::Relaxed) {
            self.force_at = Some(Instant::now() + Duration::from_millis(350));
            self.mux_at = ago();
            self.fallback_at = ago();
            for s in self.sources.values_mut() {
                if !s.failed {
                    s.at = ago();
                }
            }
        }
        let refresh = self.force_at.is_some_and(|at| at <= Instant::now());
        let mut changed = false;
        if let Some((app, result)) = self.scripts.take() {
            let entry = self.sources.entry(app.id()).or_insert_with(|| Source {
                at: ago(),
                groups: vec![],
                failed: false,
            });
            entry.failed = result.is_err();
            entry.at = Instant::now();
            if let Ok(groups) = result {
                entry.groups = groups
            }
            changed = true;
        }
        if let Some(result) = self.mux.take() {
            if let Ok(panes) = result {
                self.panes = panes
            }
            changed = true;
        }
        if let Some(groups) = self.fallback.take() {
            self.fallback_groups = groups;
            changed = true;
        }
        let cadence = if idle > 45. { 12. } else { 2.4 };
        if !switched && !refresh && self.last_scan.elapsed().as_secs_f64() < cadence && !changed {
            return;
        }
        if refresh {
            self.force_at = None
        }
        self.last_scan = Instant::now();
        self.current = current;
        self.front = front;
        let time = now();
        let mut apps = mac::apps();
        let windows = mac::windows();
        apps.retain(|a| a.regular || windows.iter().any(|w| w.pid == a.pid));
        let mut inventory = Inventory::read(&apps, &windows, mac::spaces(), front, current, time);
        let space = inventory
            .data
            .snapshot
            .spaces
            .iter()
            .find(|s| s.id == current)
            .cloned()
            .unwrap_or_else(|| Space {
                id: current,
                label: format!("Space {current}"),
                apps: vec![],
            });
        self.hub.space.send_if_modified(|prev| {
            if *prev == space {
                false
            } else {
                *prev = space;
                true
            }
        });

        if self.automate
            && self.scripts.ready()
            && (idle < 45.
                || refresh
                || switched
                || apps.iter().any(|a| {
                    automation::driver(&a.bundle).is_some() && !self.sources.contains_key(&a.id())
                }))
        {
            let next = apps
                .iter()
                .filter(|a| automation::driver(&a.bundle).is_some())
                .filter_map(|app| {
                    let age = self.sources.get(&app.id());
                    let elapsed = age.map_or(3600., |s| s.at.elapsed().as_secs_f64());
                    let period = if age.is_some_and(|s| s.failed) {
                        180.
                    } else if app.pid == front {
                        4.
                    } else {
                        35.
                    };
                    (elapsed >= period
                        || (switched && app.pid == front && elapsed >= 1. && period < 180.))
                        .then_some((app, (elapsed / period * 100.) as u64))
                })
                .max_by_key(|(_, score)| *score);
            if let Some((app, _)) = next {
                self.scripts.submit(app.clone());
            }
        }
        if self.mux_at.elapsed().as_secs() >= if idle > 45. { 30 } else { 5 } && self.mux.submit(())
        {
            self.mux_at = Instant::now()
        }
        self.sources
            .retain(|key, _| apps.iter().any(|app| app.id() == *key));
        for app in &apps {
            if let Some(source) = self.sources.get(&app.id()) {
                if source.failed {
                    inventory
                        .data
                        .snapshot
                        .notices
                        .push(format!("Check Automation permission for {}", app.name));
                }
                inventory.add_groups(
                    app,
                    &source.groups,
                    &windows,
                    None,
                    !source.failed && source.at.elapsed().as_secs() < 4,
                );
            }
        }
        self.hub
            .firefox
            .capture
            .store(self.extension_capture && idle < 45., Ordering::Relaxed);
        let browsers = self.hub.firefox.drain(&apps);
        let unconnected: Vec<_> = apps
            .iter()
            .filter(|app| {
                app.bundle.starts_with("org.mozilla.")
                    && !browsers.iter().any(|b| b.app.pid == app.pid)
            })
            .collect();
        if !unconnected.is_empty() {
            let pids = unconnected.iter().map(|a| a.pid).collect::<Vec<_>>();
            let period = if idle > 45. {
                45
            } else if pids.contains(&front) {
                5
            } else {
                15
            };
            if (self.fallback_at.elapsed().as_secs() >= period
                || space_changed
                || (switched && pids.contains(&front))
                || refresh)
                && self.fallback.ready()
                && self.fallback.submit(firefox_index::Scan {
                    windows: windows
                        .iter()
                        .filter(|w| pids.contains(&w.pid))
                        .cloned()
                        .collect(),
                    pids,
                })
            {
                self.fallback_at = Instant::now();
            }
            for app in unconnected {
                if let Some(groups) = self.fallback_groups.get(&app.pid) {
                    if groups
                        .iter()
                        .flat_map(|g| &g.tabs)
                        .any(|t| t.control.is_none())
                    {
                        inventory.data.snapshot.notices.push(
                            "Some Firefox tabs need Accessibility or the Firefox extension".into(),
                        );
                    }
                    inventory.add_groups(app, groups, &windows, Some("index"), false);
                }
            }
        }
        for browser in browsers {
            inventory.add_groups(
                &browser.app,
                &browser.groups,
                &windows,
                Some(&browser.key),
                true,
            );
            for (id, (url, bytes)) in browser.shots {
                let key = tab_id(&browser.app, Some(&browser.key), &id, &url);
                if let Some(item) = inventory
                    .data
                    .snapshot
                    .items
                    .iter_mut()
                    .find(|i| i.id == key && i.url == url)
                {
                    if self.extension_capture {
                        item.preview = storage::preview(&bytes).ok();
                    }
                }
            }
        }
        inventory.add_panes(&self.panes);
        let state = &mut inventory.data.snapshot;
        let input =
            (idle.is_finite() && idle < 45.).then(|| time.saturating_sub((idle * 1000.) as u64));
        self.tracker
            .reconcile(&self.hub.data.read().unwrap().snapshot, state, input);
        if !self.extension_capture {
            for i in &mut state.items {
                i.preview = None;
            }
        }
        if self.can_capture {
            self.previews(state, inventory.jobs, idle);
        } else {
            state
                .notices
                .push("Window previews off · Check Screen Recording access".into())
        }
        if self.last_pruned.elapsed().as_secs() >= 60 {
            self.tracker.clear_restored();
            if let Err(e) = storage::prune(state) {
                eprintln!("Cache cleanup: {e}")
            }
            self.last_pruned = Instant::now();
        }
        if self.last_saved.elapsed().as_secs() >= 20 {
            if let Err(e) = storage::save(state) {
                eprintln!("Checkpoint: {e}")
            }
            self.last_saved = Instant::now();
        }
        *self.hub.data.write().unwrap() = inventory.data;
    }

    fn previews(&mut self, state: &mut Snapshot, jobs: Vec<capture::Job>, idle: f64) {
        if let Some((job, Some(bytes))) = self.shots.take() {
            if let Ok(name) = storage::preview(&bytes) {
                for (id, url) in job.recipients {
                    if let Some(item) = state.items.iter_mut().find(|i| i.id == id && i.url == url)
                    {
                        item.preview = Some(name.clone())
                    }
                }
            }
        }
        if !self.shots.ready() || idle > 45. || self.shot_at.elapsed().as_secs() < 3 {
            return;
        }
        self.attempted.retain(|_, at| at.elapsed().as_secs() < 180);
        let priorities: HashMap<_, _> = state
            .items
            .iter()
            .map(|i| (i.id.as_str(), (i.focused, i.visible, i.preview.is_none())))
            .collect();
        let next = jobs
            .into_iter()
            .filter_map(|job| {
                let score = job
                    .recipients
                    .iter()
                    .filter_map(|(key, _)| {
                        let (focus, visible, missing) = *priorities.get(key.as_str())?;
                        let age = self
                            .attempted
                            .get(key)
                            .map_or(999, |t| t.elapsed().as_secs());
                        (age >= if missing {
                            45
                        } else if focus {
                            90
                        } else {
                            180
                        })
                        .then_some((missing, focus, visible, age))
                    })
                    .max()?;
                Some((score, job))
            })
            .max_by_key(|(score, _)| *score);
        if let Some((_, job)) = next {
            self.shot_at = Instant::now();
            for (id, _) in &job.recipients {
                self.attempted.insert(id.clone(), self.shot_at);
            }
            self.shots.submit(job);
        }
    }
}

fn main() -> Result<()> {
    let args = std::env::args().collect::<Vec<_>>();
    if args.iter().any(|x| x == "--firefox-host") {
        return firefox::host();
    }
    if args.iter().any(|x| x == "--request-screen") {
        println!("Screen Recording authorized: {}", mac::request_access());
        return Ok(());
    }
    if args.iter().any(|x| x == "--help") {
        println!("command-server [--no-automation] [--no-capture] [--request-screen]");
        return Ok(());
    }
    anyhow::ensure!(
        args.iter()
            .skip(1)
            .all(|x| matches!(x.as_str(), "--no-automation" | "--no-capture")),
        "Unknown option. See command-server --help"
    );
    let _lock = storage::prepare()?;
    let h = Hub::new();
    h.data.write().unwrap().snapshot = storage::load();
    let capture = !args.iter().any(|x| x == "--no-capture");
    let mut engine = Collector::new(
        h.clone(),
        !args.iter().any(|x| x == "--no-automation"),
        capture,
    );
    objc2::rc::autoreleasepool(|_| engine.tick());
    api::start(h.clone())?;
    eprintln!(
        "Desktop Command listening at {}",
        root().join("api.sock").display()
    );
    while !h.quit.load(Ordering::Relaxed) {
        objc2::rc::autoreleasepool(|_| {
            mac::pump();
            engine.tick();
        });
    }
    storage::save(&h.data.read().unwrap().snapshot)?;
    Ok(())
}
