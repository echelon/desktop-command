use command_core::{search::depth, Item, Snapshot, Switch, Time};
use std::collections::HashMap;

/// Collectors finish at different times. Keep restored entries private until
/// the matching live identity arrives. Never expose stale targets to clients.
pub struct Tracker {
    restored: HashMap<String, Item>,
    last: Option<Item>,
}
impl Tracker {
    pub fn clear_restored(&mut self) {
        self.restored.clear();
    }
    pub fn new(saved: &Snapshot) -> Self {
        Self {
            restored: saved
                .items
                .iter()
                .map(|i| (i.id.clone(), i.clone()))
                .collect(),
            last: leaf(saved).cloned(),
        }
    }

    pub fn reconcile(&mut self, previous: &Snapshot, current: &mut Snapshot, input: Option<Time>) {
        let old: HashMap<_, _> = previous.items.iter().map(|i| (i.id.as_str(), i)).collect();
        let now = current.sampled;
        for item in &mut current.items {
            let used = item.times.used;
            let changed = item.times.changed;
            let restored = self.restored.remove(&item.id);
            let before = old.get(item.id.as_str()).copied().or(restored.as_ref());
            if let Some(prev) = before {
                item.times = prev.times.clone();
                if (
                    prev.title.as_str(),
                    prev.detail.as_str(),
                    prev.url.as_str(),
                    prev.command.as_str(),
                    prev.cwd.as_str(),
                    &prev.spaces,
                ) != (
                    item.title.as_str(),
                    item.detail.as_str(),
                    item.url.as_str(),
                    item.command.as_str(),
                    item.cwd.as_str(),
                    &item.spaces,
                ) {
                    item.times.changed = Some(now)
                }
                if item.url == prev.url && item.preview.is_none() {
                    item.preview = prev.preview.clone()
                }
            } else {
                item.times.discovered = now;
            }
            item.times.used = item.times.used.max(used.filter(|&x| x > 0 && x <= now));
            item.times.changed = item
                .times
                .changed
                .max(changed.filter(|&x| x <= now && x > 0));
            if item.visible {
                item.times.visible = Some(now)
            }
            if item.focused {
                if !before.is_some_and(|p| p.focused) {
                    item.times.focused = Some(now);
                    if previous.sampled != 0 {
                        item.times.used = Some(now)
                    }
                }
                if let Some(input) = input.filter(|&i| i > previous.sampled && i <= now) {
                    item.times.used = item.times.used.max(Some(input));
                }
            }
        }
        // Propagate actual child activity to its enclosing window and app.
        let positions: HashMap<_, _> = current
            .items
            .iter()
            .enumerate()
            .map(|(i, item)| (item.id.clone(), i))
            .collect();
        for ix in (0..current.items.len()).rev() {
            let item = &current.items[ix];
            let changed = item.times.changed;
            let mut parent = item.parent.as_ref();
            for _ in 0..3 {
                let Some(&p) = parent.and_then(|key| positions.get(key)) else {
                    break;
                };
                let ancestor = &mut current.items[p];
                ancestor.times.changed = ancestor.times.changed.max(changed);
                parent = ancestor.parent.as_ref();
            }
        }
        current.history = previous.history.clone();
        if let Some(to) = leaf(current).cloned() {
            if let Some(from) = &self.last {
                // Do not count a more specific identity for the same focus (e.g.
                // Ghostty window becoming a pane when the tmux worker finishes).
                let same_focus = current.items.iter().any(|i| i.id == from.id && i.focused)
                    || previous
                        .items
                        .iter()
                        .any(|i| i.id == to.id && i.focused && depth(to.kind) < depth(from.kind));
                if from.id != to.id && !same_focus {
                    current.history.insert(
                        0,
                        Switch {
                            at: now,
                            from: from.id.clone(),
                            title: from.title.clone(),
                            app: from.app.clone(),
                            to: to.id.clone(),
                        },
                    );
                    current.history.truncate(150);
                }
            }
            self.last = Some(to);
        }
    }
}

fn leaf(s: &Snapshot) -> Option<&Item> {
    s.items
        .iter()
        .filter(|i| i.focused)
        .max_by_key(|i| depth(i.kind))
}

#[cfg(test)]
mod tests {
    use super::*;
    fn snap(at: u64, focus: usize) -> Snapshot {
        Snapshot {
            sampled: at,
            items: (0..2)
                .map(|x| Item {
                    id: x.to_string(),
                    focused: focus == x,
                    visible: true,
                    ..Default::default()
                })
                .collect(),
            ..Default::default()
        }
    }
    #[test]
    fn background_change_does_not_count_as_use() {
        let mut a = snap(100, 0);
        let mut tracker = Tracker::new(&Snapshot::default());
        tracker.reconcile(&Snapshot::default(), &mut a, Some(92));
        let mut b = snap(200, 0);
        b.items[1].title = "Updated".into();
        tracker.reconcile(&a, &mut b, Some(92));
        assert_eq!(b.items[1].times.changed, Some(200));
        assert_eq!(b.items[1].times.used, None);
        assert_eq!(b.items[0].times.used, Some(92));
        assert_eq!(b.items[0].times.focused, Some(100));
        let mut c = snap(300, 1);
        tracker.reconcile(&b, &mut c, Some(276));
        assert_eq!(c.history[0].from, "0");
        assert_eq!(c.items[1].times.used, Some(300));
    }

    #[test]
    fn restores_only_live_children_and_bridges_untracked_focus() {
        let mut saved = snap(100, 0);
        saved.items[1].times.discovered = 12;
        saved.items[1].preview = Some("tab.jpg".into());
        let mut tracker = Tracker::new(&saved);
        let mut empty = Snapshot {
            sampled: 200,
            ..Default::default()
        };
        tracker.reconcile(&saved, &mut empty, None);
        assert!(empty.items.is_empty());
        let mut restored = snap(300, 1);
        tracker.reconcile(&empty, &mut restored, None);
        assert_eq!(restored.items[1].times.discovered, 12);
        assert_eq!(restored.items[1].preview.as_deref(), Some("tab.jpg"));
        assert_eq!(restored.history[0].from, "0");
    }
}
