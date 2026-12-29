use crate::{
    mac::{App, CgRect, WindowInfo},
    worker::output,
};
use anyhow::{ensure, Result};
use command_core::{Kind, Op};
use serde::Deserialize;
use std::process::Command;

pub fn driver(bundle: &str) -> Option<&'static str> {
    Some(match bundle {
        "com.google.Chrome"
        | "com.google.Chrome.canary"
        | "com.google.Chrome.beta"
        | "org.chromium.Chromium"
        | "com.brave.Browser"
        | "com.microsoft.edgemac"
        | "com.vivaldi.Vivaldi" => "chromium",
        "com.apple.Safari" | "com.apple.SafariTechnologyPreview" => "safari",
        "com.mitchellh.ghostty" => "ghostty",
        "com.apple.Terminal" => "terminal",
        "com.googlecode.iterm2" => "iterm",
        _ => return None,
    })
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub struct Group {
    #[serde(skip)]
    pub window: Option<u32>,
    pub name: String,
    pub bounds: Option<CgRect>,
    pub tabs: Vec<Tab>,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub struct Tab {
    #[serde(skip)]
    pub control: Option<crate::mac::firefox::Target>,
    pub id: String,
    pub title: Option<String>,
    pub url: Option<String>,
    pub tty: String,
    pub command: String,
    pub pid: i32,
    pub cwd: String,
    pub selected: bool,
    pub showing: bool,
    pub used: Option<u64>,
}

impl Tab {
    pub fn kind(&self, app: &App) -> Kind {
        match driver(&app.bundle) {
            Some("ghostty" | "terminal" | "iterm") => Kind::Terminal,
            _ => Kind::Tab,
        }
    }
}

fn invoke(app: &App, op: &str, id: &str, guard: &str, timeout: u64) -> Result<String> {
    let driver = driver(&app.bundle).ok_or_else(|| anyhow::anyhow!("Unsupported app"))?;
    output(
        Command::new("/usr/bin/osascript").args([
            "-l",
            "JavaScript",
            "-e",
            include_str!("automation.js"),
            "--",
            &app.bundle,
            driver,
            op,
            id,
            guard,
        ]),
        timeout,
    )
}

pub fn scan(app: App) -> (App, Result<Vec<Group>>) {
    let result = (|| {
        let mut groups: Vec<Group> = serde_json::from_str(&invoke(&app, "scan", "", "", 12)?)?;
        for t in groups.iter_mut().flat_map(|w| &mut w.tabs) {
            if t.pid > 0 {
                let mut name = [0u8; 256];
                let len =
                    unsafe { libc::proc_name(t.pid, name.as_mut_ptr().cast(), name.len() as u32) };
                if len > 0 {
                    t.command = String::from_utf8_lossy(&name[..len as usize]).to_string()
                }
            }
        }
        Ok(groups)
    })();
    (app, result)
}

pub fn action(app: &App, op: Op, id: &str, url: &str) -> Result<()> {
    app.verify()?;
    let reply = invoke(
        app,
        if op == Op::Close { "close" } else { "focus" },
        id,
        url,
        4,
    )?;
    ensure!(reply.trim() == "ok", "Target unavailable");
    Ok(())
}

/// Match by geometry and title. Don't attach a tab to a random Space on a tie.
pub fn matching<'a>(group: &Group, windows: &[&'a WindowInfo]) -> Option<&'a WindowInfo> {
    if let Some(id) = group.window {
        return windows.iter().copied().find(|w| w.id == id);
    }
    if windows.len() == 1 {
        return Some(windows[0]);
    }
    let mut best = 0;
    let mut result = None;
    for &w in windows {
        let mut score = 0;
        if !group.name.is_empty()
            && w.title
                .as_ref()
                .is_some_and(|title| title.contains(&group.name))
        {
            score += 3
        }
        if let Some(b) = group.bounds {
            let a = w.bounds;
            if (a.x - b.x).abs()
                + (a.y - b.y).abs()
                + (a.width - b.width).abs()
                + (a.height - b.height).abs()
                < 12.
            {
                score += 2
            }
        }
        if score > best {
            result = Some(w);
            best = score
        } else if score == best {
            result = None
        }
    }
    result
}
