//! Build the index once per snapshot. Typing never waits for the server.
use super::*;
use std::collections::{HashMap, HashSet};
use url::Url;

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub enum View {
    #[default]
    Recent,
    Oldest,
    Here,
    Apps,
    Tabs,
    Terminals,
    Duplicates,
    Related,
    Trail,
}

impl View {
    pub const ALL: [View; 9] = [
        Self::Recent,
        Self::Oldest,
        Self::Here,
        Self::Apps,
        Self::Tabs,
        Self::Terminals,
        Self::Duplicates,
        Self::Related,
        Self::Trail,
    ];
    pub fn label(self) -> &'static str {
        match self {
            Self::Recent => "Recent",
            Self::Oldest => "Least used",
            Self::Here => "This Space",
            Self::Apps => "Apps",
            Self::Tabs => "Tabs",
            Self::Terminals => "Terminals",
            Self::Duplicates => "Duplicates",
            Self::Related => "Related",
            Self::Trail => "Trail",
        }
    }
}

#[derive(Default)]
pub struct Index {
    records: Vec<Record>,
    counts: HashMap<String, usize>,
    trail: HashMap<String, usize>,
}

#[derive(Default)]
struct Record {
    fields: Vec<String>,
    key: String,
    host: String,
    tokens: HashSet<String>,
}

fn record(snapshot: &Snapshot, item: &Item) -> Record {
    let labels = item
        .spaces
        .iter()
        .map(|&id| snapshot.label(id))
        .collect::<Vec<_>>()
        .join(" ");
    // A fuzzy term must match within one field. Otherwise "chr" can match
    // the c in "Project" plus an h and r from an unrelated URL.
    let fields = [
        item.title.as_str(),
        item.app.as_str(),
        &item.detail,
        &item.url,
        &item.command,
        &item.cwd,
        item.kind.label(),
        &labels,
    ]
    .into_iter()
    .filter(|s| !s.is_empty())
    .map(str::to_lowercase)
    .collect();
    let mut rec = Record {
        fields,
        ..Default::default()
    };
    if let Ok(mut url) = Url::parse(&item.url) {
        rec.host = url
            .host_str()
            .unwrap_or_default()
            .trim_start_matches("www.")
            .to_owned();
        if !rec.host.is_empty() {
            url.set_fragment(None);
            rec.key = url.to_string();
        }
    } else if matches!(item.kind, Kind::Terminal | Kind::Pane)
        && !item.cwd.is_empty()
        && !item.command.is_empty()
    {
        rec.key = format!("{:?}\t{}\t{}", item.kind, item.cwd, item.command);
    } else if item.kind == Kind::Window && !item.title.is_empty() && item.title != item.app {
        rec.key = format!("{}\t{}", item.app, item.title);
    }
    rec.tokens = format!(
        "{} {}",
        item.title,
        item.cwd.rsplit('/').next().unwrap_or("")
    )
    .to_lowercase()
    .split(|c: char| !c.is_alphanumeric())
    .filter(|t| {
        t.len() > 3
            && !matches!(
                *t,
                "https"
                    | "http"
                    | "google"
                    | "firefox"
                    | "chrome"
                    | "window"
                    | "terminal"
                    | "untitled"
            )
    })
    .map(String::from)
    .collect();
    rec
}

impl Index {
    pub fn new(snapshot: &Snapshot) -> Self {
        let records: Vec<_> = snapshot
            .items
            .iter()
            .map(|item| record(snapshot, item))
            .collect();
        let mut counts = HashMap::new();
        for r in &records {
            if !r.key.is_empty() {
                *counts.entry(r.key.clone()).or_default() += 1;
            }
        }
        let mut trail = HashMap::new();
        for (ix, switch) in snapshot.history.iter().enumerate() {
            trail.entry(switch.from.clone()).or_insert(ix);
        }
        Self {
            records,
            counts,
            trail,
        }
    }

    pub fn results(
        &self,
        snapshot: &Snapshot,
        view: View,
        query: &str,
        anchor: Option<usize>,
    ) -> Vec<usize> {
        let query = query.to_lowercase();
        let mut hits = Vec::new();
        for (i, item) in snapshot.items.iter().enumerate() {
            let r = &self.records[i];
            let mut relation = 0;
            let matches = match view {
                View::Recent | View::Oldest => true,
                View::Here => item.spaces.contains(&snapshot.current),
                View::Apps => item.kind == Kind::App,
                View::Tabs => item.kind == Kind::Tab,
                View::Terminals => matches!(item.kind, Kind::Terminal | Kind::Pane),
                View::Duplicates => self.counts.get(&r.key).copied().unwrap_or(0) > 1,
                View::Trail => self.trail.contains_key(&item.id),
                View::Related => {
                    let Some(j) = anchor.filter(|&j| j != i) else {
                        continue;
                    };
                    let base = &snapshot.items[j];
                    let b = &self.records[j];
                    relation = if !r.host.is_empty() && r.host == b.host {
                        8
                    } else {
                        0
                    } + if !item.cwd.is_empty() && item.cwd == base.cwd {
                        10
                    } else {
                        0
                    } + r.tokens.intersection(&b.tokens).count() * 3
                        + usize::from(item.spaces.iter().any(|s| base.spaces.contains(s)))
                        + usize::from(
                            item.app == base.app
                                && (base.kind == Kind::App || item.kind == Kind::App),
                        ) * 2;
                    relation > 0
                }
            };
            if !matches {
                continue;
            }
            if let Some(score) = query.split_whitespace().try_fold(0usize, |total, word| {
                r.fields
                    .iter()
                    .filter_map(|field| fuzzy(field, word))
                    .max()
                    .map(|s| total + s)
            }) {
                hits.push((i, score, relation));
            }
        }
        hits.sort_by(|&(i, a, x), &(j, b, y)| {
            let l = &snapshot.items[i];
            let r = &snapshot.items[j];
            b.cmp(&a)
                .then_with(|| y.cmp(&x))
                .then_with(|| match view {
                    View::Duplicates => self.records[i].key.cmp(&self.records[j].key),
                    View::Trail => self.trail[&l.id].cmp(&self.trail[&r.id]),
                    View::Oldest => l
                        .times
                        .used
                        .cmp(&r.times.used)
                        .then(l.times.discovered.cmp(&r.times.discovered)),
                    _ => std::cmp::Ordering::Equal,
                })
                .then_with(|| r.times.used.cmp(&l.times.used))
                .then_with(|| depth(r.kind).cmp(&depth(l.kind)))
                .then_with(|| l.title.cmp(&r.title))
        });
        hits.into_iter().map(|h| h.0).collect()
    }
}

pub fn depth(kind: Kind) -> u8 {
    match kind {
        Kind::App => 0,
        Kind::Window => 1,
        Kind::Tab | Kind::Terminal => 2,
        Kind::Pane => 3,
    }
}

fn fuzzy(text: &str, word: &str) -> Option<usize> {
    if let Some(offset) = text.find(word) {
        return Some(1000 - offset.min(500) + usize::from(offset == 0) * 500);
    }
    let mut chars = text.char_indices();
    let mut prev = None;
    let mut score = 0;
    for target in word.chars() {
        let (pos, c) = chars.find(|(_, c)| *c == target)?;
        if prev == Some(pos) {
            score += 12;
        }
        if pos == 0 || text[..pos].ends_with([' ', '/', '-', '.']) {
            score += 8;
        }
        prev = Some(pos + c.len_utf8());
    }
    Some(score.min(400))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn ranks_and_filters() {
        let mut s = Snapshot::default();
        for (n, url) in [
            "https://example.com/Rust#intro",
            "https://example.com/Rust",
            "https://example.com/rust",
            "https://other.org/",
        ]
        .iter()
        .enumerate()
        {
            s.items.push(Item {
                id: n.to_string(),
                kind: Kind::Tab,
                url: url.to_string(),
                title: format!("T{n}"),
                times: Times {
                    used: (n != 0).then_some(n as u64),
                    ..Default::default()
                },
                ..Default::default()
            });
        }
        let idx = Index::new(&s);
        assert_eq!(idx.results(&s, View::Oldest, "", None), [0, 1, 2, 3]);
        assert_eq!(idx.results(&s, View::Duplicates, "", None), [1, 0]);
        assert_eq!(idx.results(&s, View::Related, "", Some(0)), [2, 1]);
        assert_eq!(idx.results(&s, View::Recent, "T1 exmpl", None), [1]);
        assert!(idx.results(&s, View::Recent, "unmatched", None).is_empty());
        assert!(fuzzy("déjà vu", "dàv").is_some());
    }
}

#[cfg(test)]
mod scale {
    use super::*;

    #[test]
    fn thousand_tab_search() {
        let mut snapshot = Snapshot::default();
        for i in 0..1000 {
            snapshot.items.push(Item {
                id: i.to_string(),
                kind: Kind::Tab,
                app: if i % 2 == 0 {
                    "Google Chrome"
                } else {
                    "Firefox"
                }
                .into(),
                url: format!("https://example.org/project/{}", i / 2),
                title: format!("Project notes {i}"),
                ..Default::default()
            });
        }
        let start = std::time::Instant::now();
        let index = Index::new(&snapshot);
        let built = start.elapsed();
        let start = std::time::Instant::now();
        for _ in 0..100 {
            let hits = index.results(&snapshot, View::Tabs, "chr prj", None);
            assert_eq!(hits.len(), 500);
        }
        eprintln!(
            "1,000 tabs: index {built:?}, mean filtered search {:?}",
            start.elapsed() / 100
        );
        assert_eq!(
            index.results(&snapshot, View::Duplicates, "", None).len(),
            1000
        );
    }
}
