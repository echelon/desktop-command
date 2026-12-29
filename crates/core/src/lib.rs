//! The shared local protocol. Clients send opaque IDs, never process commands.
pub mod search;
use anyhow::{ensure, Result};
use serde::{Deserialize, Serialize};
use std::{
    os::unix::fs::MetadataExt,
    path::PathBuf,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

pub type Time = u64;

pub fn now() -> Time {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

pub fn root() -> PathBuf {
    PathBuf::from(format!("/tmp/desktop-command-{}", unsafe {
        libc::geteuid()
    }))
}

pub fn validate_root() -> Result<()> {
    let m = root().symlink_metadata()?;
    ensure!(
        m.is_dir() && m.uid() == unsafe { libc::geteuid() } && m.mode() & 0o077 == 0,
        "expected a private, user-owned directory at {}",
        root().display()
    );
    Ok(())
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    #[default]
    App,
    Window,
    Tab,
    Terminal,
    Pane,
}

impl Kind {
    pub fn label(self) -> &'static str {
        match self {
            Self::App => "App",
            Self::Window => "Window",
            Self::Tab => "Tab",
            Self::Terminal => "Terminal",
            Self::Pane => "tmux",
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct Times {
    pub discovered: Time,
    pub used: Option<Time>,
    pub focused: Option<Time>,
    pub visible: Option<Time>,
    pub changed: Option<Time>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct Item {
    pub id: String,
    pub kind: Kind,
    /// Direct parent in the app → window → tab/terminal → pane hierarchy.
    pub parent: Option<String>,
    pub app: String,
    pub title: String,
    pub detail: String,
    pub url: String,
    pub command: String,
    pub cwd: String,
    pub spaces: Vec<u64>,
    pub focused: bool,
    pub visible: bool,
    pub times: Times,
    pub preview: Option<String>,
    pub can_close: bool,
    pub can_focus: bool,
}

impl Item {
    pub fn subtitle(&self) -> String {
        if !self.url.is_empty() {
            return self.url.clone();
        }
        if !self.cwd.is_empty() {
            return self.cwd.clone();
        }
        self.detail.clone()
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Space {
    pub id: u64,
    pub label: String,
    pub apps: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Switch {
    pub at: Time,
    pub from: String,
    pub title: String,
    pub app: String,
    pub to: String,
}

#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Snapshot {
    pub sampled: Time,
    pub current: u64,
    pub spaces: Vec<Space>,
    pub items: Vec<Item>,
    pub history: Vec<Switch>,
    pub notices: Vec<String>,
}

impl Snapshot {
    pub fn label(&self, id: u64) -> String {
        self.spaces
            .iter()
            .find(|s| s.id == id)
            .map(|s| s.label.clone())
            .unwrap_or_else(|| format!("Space {id}"))
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Op {
    Focus,
    Close,
    ForceQuit,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct Action {
    pub op: Op,
    pub ids: Vec<String>,
}

#[derive(Debug, Default, Serialize, Deserialize)]
pub struct Outcome {
    pub accepted: usize,
    pub failures: Vec<String>,
}

#[derive(Clone)]
pub struct Client(reqwest::blocking::Client);

impl Client {
    pub fn new() -> Result<Self> {
        Ok(Self(
            reqwest::blocking::Client::builder()
                .unix_socket(root().join("api.sock"))
                .no_proxy()
                .timeout(Duration::from_secs(35))
                .build()?,
        ))
    }

    pub fn snapshot(&self) -> Result<Snapshot> {
        validate_root()?;
        Ok(self
            .0
            .get("http://localhost/v1/snapshot")
            .timeout(Duration::from_secs(3))
            .send()?
            .error_for_status()?
            .json()?)
    }

    pub fn space(&self, after: u64) -> Result<Space> {
        validate_root()?;
        Ok(self
            .0
            .get(format!("http://localhost/v1/space?after={after}"))
            .send()?
            .error_for_status()?
            .json()?)
    }

    pub fn act(&self, action: &Action) -> Result<Outcome> {
        validate_root()?;
        Ok(self
            .0
            .post("http://localhost/v1/action")
            .timeout(Duration::from_secs(240))
            .json(action)
            .send()?
            .error_for_status()?
            .json()?)
    }

    pub fn firefox(&self, message: &[u8]) -> Result<Vec<u8>> {
        validate_root()?;
        Ok(self
            .0
            .post("http://localhost/v1/firefox")
            .header("Content-Type", "application/json")
            .body(message.to_vec())
            .send()?
            .error_for_status()?
            .bytes()?
            .to_vec())
    }
}
