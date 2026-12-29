//! Raw declarations for the private SkyLight ("CGS") calls this crate uses.
//!
//! These are undocumented but have been stable for a decade and back tools such
//! as yabai, Amethyst, and Hammerspoon. None of them need Accessibility or
//! Screen Recording permission. CoreGraphics re-exports the CGS names from
//! SkyLight, so linking the public framework is enough.

use core_foundation_sys::array::CFArrayRef;

pub type ConnectionId = i32;
pub type SpaceId = u64;
pub type CgError = i32;

/// `CGSCopySpacesForWindows` mask: current + other + user spaces.
pub const ALL_SPACES_MASK: i32 = 0x7;

#[link(name = "CoreGraphics", kind = "framework")]
extern "C" {
    pub fn CGSMainConnectionID() -> ConnectionId;
    pub fn CGSGetActiveSpace(cid: ConnectionId) -> SpaceId;
    pub fn CGSCopyManagedDisplaySpaces(cid: ConnectionId) -> CFArrayRef;
    pub fn CGSCopySpacesForWindows(cid: ConnectionId, mask: i32, windows: CFArrayRef)
        -> CFArrayRef;
    pub fn CGSGetWindowTags(cid: ConnectionId, window: u32, tags: *mut u32, bits: i32) -> CgError;

    // Public CoreGraphics.
    pub fn CGWindowListCopyWindowInfo(options: u32, relative_to: u32) -> CFArrayRef;
}

/// `kCGWindowListOptionAll` and `kCGWindowListExcludeDesktopElements`.
pub const WINDOW_LIST_ALL: u32 = 0;
pub const WINDOW_LIST_EXCLUDE_DESKTOP: u32 = 1 << 4;

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct CgRect {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

#[link(name = "CoreGraphics", kind = "framework")]
extern "C" {
    pub fn CGPreflightScreenCaptureAccess() -> bool;
    pub fn CGRequestScreenCaptureAccess() -> bool;
    pub fn CGEventSourceSecondsSinceLastEventType(state: i32, kind: u32) -> f64;
}
