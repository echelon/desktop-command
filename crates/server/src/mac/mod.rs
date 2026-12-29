//! Space and window readers adapted from echelon/mac-spaces-labels' spaces_sys.
//! Keep the private CGS calls isolated, and use public AppKit for app identity.
mod cf;
mod ffi;
pub mod firefox;
mod snapshot;
mod windows;

use anyhow::{bail, ensure, Context, Result};
use command_core::{Op, Space};
use core_foundation_sys::{base::CFTypeRef, runloop::*};
use objc2::rc::Retained;
use objc2_app_kit::{
    NSApplicationActivationOptions, NSApplicationActivationPolicy, NSRunningApplication,
    NSWorkspace,
};
use std::ffi::c_void;

pub use ffi::CgRect;
pub use windows::WindowInfo;

#[derive(Clone, Debug)]
pub struct App {
    pub pid: i32,
    pub bundle: String,
    pub name: String,
    pub start: u64,
    pub regular: bool,
    pub hidden: bool,
}

fn launched(app: &NSRunningApplication) -> u64 {
    app.launchDate()
        .map_or(0, |date| (date.timeIntervalSince1970() * 1000.) as u64)
}

impl App {
    pub fn id(&self) -> String {
        format!("a:{}:{}", self.pid, self.start)
    }
    pub fn verify(&self) -> Result<Retained<NSRunningApplication>> {
        let app = NSRunningApplication::runningApplicationWithProcessIdentifier(self.pid)
            .context("App has exited")?;
        ensure!(
            !app.isTerminated()
                && launched(&app) == self.start
                && app
                    .bundleIdentifier()
                    .map(|s| s.to_string())
                    .unwrap_or_default()
                    == self.bundle,
            "App has changed"
        );
        Ok(app)
    }

    pub fn can_quit(&self) -> bool {
        self.regular
            && !matches!(
                self.bundle.as_str(),
                "com.apple.finder"
                    | "com.apple.loginwindow"
                    | "com.apple.dock"
                    | "com.apple.WindowManager"
            )
    }

    pub fn act(&self, op: Op) -> Result<()> {
        let app = self.verify()?;
        match op {
            Op::Focus => {
                app.unhide();
                ensure!(
                    app.activateWithOptions(NSApplicationActivationOptions::empty()),
                    "Activation declined"
                )
            }
            Op::Close => ensure!(self.can_quit() && app.terminate(), "Quit declined"),
            Op::ForceQuit => ensure!(
                self.can_quit() && app.forceTerminate(),
                "Force quit declined"
            ),
        }
        Ok(())
    }
}

pub fn pump() {
    // AppKit caches running/frontmost properties until the main run loop turns.
    unsafe {
        CFRunLoopRunInMode(kCFRunLoopDefaultMode, 0.1, 0);
    }
}

pub fn front() -> i32 {
    NSWorkspace::sharedWorkspace()
        .frontmostApplication()
        .map_or(0, |a| a.processIdentifier())
}

pub fn apps() -> Vec<App> {
    NSWorkspace::sharedWorkspace()
        .runningApplications()
        .iter()
        .filter_map(|a| {
            let pid = a.processIdentifier();
            let name = a.localizedName()?.to_string();
            let bundle = a
                .bundleIdentifier()
                .map(|x| x.to_string())
                .unwrap_or_default();
            if pid <= 0
                || a.isTerminated()
                || pid == std::process::id() as i32
                || bundle.starts_with("io.echelon.desktop-command")
                || matches!(
                    name.as_str(),
                    "desktop-command" | "space-label" | "Desktop Command" | "Space Label"
                )
            {
                return None;
            }
            Some(App {
                pid,
                name,
                bundle,
                regular: a.activationPolicy() == NSApplicationActivationPolicy::Regular,
                start: launched(&a),
                hidden: a.isHidden(),
            })
        })
        .collect()
}

pub fn windows() -> Vec<WindowInfo> {
    windows::windows(
        unsafe { ffi::CGSMainConnectionID() },
        std::process::id() as i32,
    )
}

pub fn active() -> u64 {
    unsafe { ffi::CGSGetActiveSpace(ffi::CGSMainConnectionID()) }
}

pub fn idle() -> f64 {
    unsafe { ffi::CGEventSourceSecondsSinceLastEventType(0, u32::MAX) }
}

pub fn spaces() -> Vec<Space> {
    let snap = snapshot::read(unsafe { ffi::CGSMainConnectionID() });
    let multiple = snap.displays.len() > 1;
    let mut all = vec![];
    for (index, d) in snap.displays.iter().enumerate() {
        for s in &d.spaces {
            let mut label = s.desktop_number.map_or_else(
                || format!("Full screen {}", s.id),
                |n| format!("Desktop {n}"),
            );
            if multiple {
                label = format!("Display {} · {}", index + 1, label)
            }
            all.push(Space {
                id: s.id,
                label,
                apps: vec![],
            });
        }
    }
    all
}

pub fn capture_access() -> bool {
    unsafe { ffi::CGPreflightScreenCaptureAccess() }
}
pub fn request_access() -> bool {
    unsafe { ffi::CGRequestScreenCaptureAccess() }
}

#[link(name = "ApplicationServices", kind = "framework")]
extern "C" {
    fn AXIsProcessTrusted() -> bool;
    fn AXUIElementCreateApplication(pid: i32) -> CFTypeRef;
    fn AXUIElementCopyAttributeValue(el: CFTypeRef, key: *const c_void, out: *mut CFTypeRef)
        -> i32;
    fn AXUIElementSetAttributeValue(el: CFTypeRef, key: *const c_void, value: CFTypeRef) -> i32;
    fn AXUIElementPerformAction(el: CFTypeRef, action: *const c_void) -> i32;
    fn AXUIElementSetMessagingTimeout(el: CFTypeRef, seconds: f32) -> i32;
    fn _AXUIElementGetWindow(el: CFTypeRef, id: *mut u32) -> i32;
}

pub fn trusted() -> bool {
    unsafe { AXIsProcessTrusted() }
}

unsafe fn attr(el: CFTypeRef, name: &str) -> Result<cf::Owned> {
    let mut value = std::ptr::null();
    ensure!(
        AXUIElementCopyAttributeValue(el, cf::new_string(name).as_ptr(), &mut value) == 0,
        "Window attribute unavailable"
    );
    cf::Owned::new(value).context("Missing window attribute")
}

pub fn window_action(app: &App, id: u32, op: Op) -> Result<()> {
    app.verify()?;
    ensure!(
        trusted(),
        "Enable Accessibility to control individual windows"
    );
    unsafe {
        let ax =
            cf::Owned::new(AXUIElementCreateApplication(app.pid)).context("App inaccessible")?;
        AXUIElementSetMessagingTimeout(ax.as_ptr(), 1.0);
        let windows = attr(ax.as_ptr(), "AXWindows")?;
        for w in cf::array_items(windows.as_ptr()) {
            let mut wid = 0;
            if _AXUIElementGetWindow(w, &mut wid) != 0 || wid != id {
                continue;
            }
            match op {
                Op::Focus => {
                    AXUIElementSetAttributeValue(
                        w,
                        cf::new_string("AXMinimized").as_ptr(),
                        core_foundation_sys::number::kCFBooleanFalse as _,
                    );
                    app.act(op)?;
                    ensure!(
                        AXUIElementPerformAction(w, cf::new_string("AXRaise").as_ptr()) == 0,
                        "Raise declined"
                    );
                }
                Op::ForceQuit => bail!("Only applications can be force quit"),
                Op::Close => {
                    let button = attr(w, "AXCloseButton")?;
                    ensure!(
                        AXUIElementPerformAction(
                            button.as_ptr(),
                            cf::new_string("AXPress").as_ptr()
                        ) == 0,
                        "Close declined"
                    );
                }
            }
            return Ok(());
        }
    }
    bail!("Window has closed")
}
