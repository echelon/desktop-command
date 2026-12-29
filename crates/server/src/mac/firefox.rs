//! Firefox without the optional extension. Only traverse the browser's tab strip.
//! Never press a saved tab position, send a keystroke, or select a web page control.
use super::{
    _AXUIElementGetWindow, attr,
    cf::{self, Owned},
    AXUIElementCreateApplication, AXUIElementPerformAction, AXUIElementSetMessagingTimeout, App,
};
use anyhow::{bail, ensure, Context, Result};
use command_core::Op;
use core_foundation_sys::{
    base::{CFEqual, CFHash, CFRetain},
    number::kCFBooleanTrue,
};
use std::{collections::HashMap, thread, time::Duration};

#[derive(Clone, Debug)]
pub struct Live {
    pub title: String,
    pub key: usize,
    pub selected: bool,
}

#[derive(Clone, Debug)]
pub struct Target {
    pub window: u32,
    pub title: String,
    // A window on a different Space may not have exposed its tab strip yet.
    pub key: Option<usize>,
}

struct Element(Owned);
impl Element {
    fn app(pid: i32) -> Result<Self> {
        ensure!(
            super::trusted(),
            "Enable Accessibility for Firefox tab controls"
        );
        unsafe {
            let el =
                Owned::new(AXUIElementCreateApplication(pid)).context("Firefox unavailable")?;
            AXUIElementSetMessagingTimeout(el.as_ptr(), 0.4);
            Ok(Self(el))
        }
    }

    fn get(&self, name: &str) -> Option<Owned> {
        unsafe { attr(self.0.as_ptr(), name).ok() }
    }

    fn text(&self, name: &str) -> Option<String> {
        unsafe { cf::string(self.get(name)?.as_ptr()) }
    }

    fn list(&self, name: &str) -> Vec<Self> {
        let Some(values) = self.get(name) else {
            return vec![];
        };
        unsafe {
            cf::array_items(values.as_ptr())
                .filter_map(|e| Owned::new(CFRetain(e)).map(Self))
                .collect()
        }
    }

    fn window(&self, id: u32) -> Option<Self> {
        self.list("AXWindows").into_iter().find(|w| {
            let mut actual = 0;
            unsafe { _AXUIElementGetWindow(w.0.as_ptr(), &mut actual) == 0 && actual == id }
        })
    }

    fn press(&self) -> Result<()> {
        let action = cf::new_string("AXPress");
        ensure!(
            unsafe { AXUIElementPerformAction(self.0.as_ptr(), action.as_ptr()) } == 0,
            "Firefox declined the action"
        );
        Ok(())
    }

    fn strip(&self, depth: u8) -> Option<Self> {
        if depth == 0 {
            return None;
        }
        for child in self.list("AXChildren") {
            match child.text("AXRole").as_deref() {
                Some("AXTabGroup")
                    if child.text("AXDOMIdentifier").as_deref() == Some("tabbrowser-tabs") =>
                {
                    return Some(child)
                }
                Some("AXGroup" | "AXToolbar" | "AXScrollArea" | "AXSplitGroup")
                    if child.text("AXSubrole").as_deref() != Some("AXTabPanel") =>
                {
                    if let Some(strip) = child.strip(depth - 1) {
                        return Some(strip);
                    }
                }
                _ => {}
            }
        }
        None
    }

    fn key(&self) -> usize {
        unsafe { CFHash(self.0.as_ptr()) }
    }

    fn tab_title(&self) -> Option<String> {
        if self.text("AXSubrole")?.as_str() != "AXTabButton" {
            return None;
        }
        self.text("AXTitle")
    }

    fn selected(&self) -> bool {
        self.get("AXSelected")
            .is_some_and(|x| x.as_ptr() == unsafe { kCFBooleanTrue as _ })
    }

    fn close_button(&self) -> Option<Self> {
        self.list("AXChildren").into_iter().find(|child| {
            child.text("AXRole").as_deref() == Some("AXButton")
                && matches!(
                    child.text("AXTitle").as_deref(),
                    Some("Close tab" | "Close Tab")
                )
        })
    }

    // Only invoked on explicit request. AXWindows can omit other Spaces.
    // Firefox's Window menu lists them by full WindowServer title. Require
    // one exact menu entry and then check the actual window number.
    fn reveal(&self, app: &App, id: u32) -> Result<Self> {
        let windows = super::windows();
        let title = windows
            .iter()
            .find(|w| w.pid == app.pid && w.id == id)
            .and_then(|w| w.title.as_deref())
            .context("Firefox window changed · Refresh with ⌘R")?;
        ensure!(
            windows
                .iter()
                .filter(|w| w.pid == app.pid && w.title.as_deref() == Some(title))
                .count()
                == 1,
            "Two Firefox windows have this title · Switch to the target Space first"
        );
        let menu = Self(self.get("AXMenuBar").context("Firefox menu unavailable")?);
        let mut matches = menu
            .list("AXChildren")
            .into_iter()
            .filter(|m| m.text("AXTitle").as_deref() == Some("Window"))
            .flat_map(|m| m.list("AXChildren"))
            .flat_map(|m| m.list("AXChildren"))
            .filter(|m| m.text("AXTitle").as_deref() == Some(title));
        let entry = matches
            .next()
            .context("Switch to the Firefox Space or connect the extension")?;
        ensure!(matches.next().is_none(), "Firefox window is ambiguous");
        app.act(Op::Focus)?;
        entry.press()?;
        for _ in 0..35 {
            thread::sleep(Duration::from_millis(50));
            if let Some(w) = self.window(id) {
                return Ok(w);
            }
        }
        bail!("Could not reach the requested Firefox window")
    }
}

pub fn tabs<'a>(
    pid: i32,
    window: u32,
    previous: impl Iterator<Item = &'a Target>,
) -> Option<Vec<Live>> {
    let strip = Element::app(pid).ok()?.window(window)?.strip(6)?;
    let active = strip.get("AXValue")?;
    // The strip gives us selection and all child references in two calls.
    // Reuse names until the recovery file changes. Actions always re-read
    // the actual control's role and title, independently of this cache.
    let known: HashMap<_, _> = previous
        .filter(|t| t.window == window)
        .filter_map(|t| Some((t.key?, &t.title)))
        .collect();
    let tabs: Vec<_> = strip
        .list("AXChildren")
        .into_iter()
        .filter_map(|el| {
            let key = el.key();
            let selected = unsafe { CFEqual(el.0.as_ptr(), active.as_ptr()) != 0 };
            let title = known
                .get(&key)
                .copied()
                .cloned()
                .or_else(|| el.tab_title())?;
            Some(Live {
                title,
                selected,
                key,
            })
        })
        .collect();
    tabs.iter().any(|t| t.selected).then_some(tabs)
}

impl Target {
    pub fn act(&self, app: &App, op: Op) -> Result<()> {
        app.verify()?;
        let ax = Element::app(app.pid)?;
        let window = match ax.window(self.window) {
            Some(w) => w,
            None => ax.reveal(app, self.window)?,
        };
        let strip = window
            .strip(6)
            .context("Firefox tab strip unavailable · Connect the extension")?;
        let mut matches = strip.list("AXChildren").into_iter().filter(|tab| {
            self.key.is_none_or(|k| k == tab.key())
                && !self.title.is_empty()
                && tab.tab_title().as_deref() == Some(&self.title)
        });
        let tab = matches
            .next()
            .context("Firefox tab changed · Refresh with ⌘R")?;
        ensure!(
            matches.next().is_none(),
            "Multiple Firefox tabs match · Refresh on the target Space"
        );
        match op {
            Op::Focus => {
                super::window_action(app, self.window, Op::Focus)?;
                tab.press()?;
                for _ in 0..20 {
                    thread::sleep(Duration::from_millis(30));
                    if tab.selected() {
                        return Ok(());
                    }
                }
                bail!("Firefox did not select this tab")
            }
            Op::Close => {
                // In a crowded tab strip Firefox may show a close button only
                // for the selected tab. Never fall back to closing a window.
                let mut button = tab.close_button();
                if button.is_none() && !tab.selected() {
                    tab.press()?;
                    for _ in 0..10 {
                        thread::sleep(Duration::from_millis(30));
                        if tab.selected() {
                            button = tab.close_button();
                            if button.is_some() {
                                break;
                            }
                        }
                    }
                }
                let button =
                    button.context("Firefox did not expose Close tab · Connect the extension")?;
                ensure!(
                    tab.tab_title().as_deref() == Some(self.title.as_str())
                        && strip
                            .list("AXChildren")
                            .iter()
                            .any(|el| unsafe { CFEqual(el.0.as_ptr(), tab.0.as_ptr()) != 0 }),
                    "Firefox tab changed · Refresh with ⌘R"
                );
                button.press()?;
                for _ in 0..20 {
                    thread::sleep(Duration::from_millis(35));
                    if !strip
                        .list("AXChildren")
                        .iter()
                        .any(|el| el.key() == tab.key())
                        && tab.text("AXSubrole").as_deref() != Some("AXTabButton")
                    {
                        return Ok(());
                    }
                }
                bail!("Firefox has not closed this tab · Check for a prompt")
            }
            Op::ForceQuit => bail!("Only applications can be force quit"),
        }
    }
}
