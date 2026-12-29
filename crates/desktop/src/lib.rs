//! Shared GPUI window policy for the palette and the click-through label.
use gpui::{prelude::*, *};
use objc2::{rc::Retained, MainThreadMarker};
use objc2_app_kit::{
    NSApplication, NSApplicationActivationPolicy, NSScreen, NSView, NSWindow,
    NSWindowCollectionBehavior as Behavior,
};
use objc2_foundation::NSPoint;
use raw_window_handle::{HasWindowHandle, RawWindowHandle};

pub const BG: u32 = 0x14181f;
pub const PANEL: u32 = 0x191e27;
pub const LINE: u32 = 0x2b323e;
pub const MUTED: u32 = 0x9ba9bc;
pub const INK: u32 = 0xf1f4fa;
pub const TEAL: u32 = 0x72dfc8;
pub const RED: u32 = 0xff9490;
pub const BLUE: u32 = 0x9fbfff;

pub fn native(window: &Window) -> Retained<NSWindow> {
    let RawWindowHandle::AppKit(handle) = HasWindowHandle::window_handle(window).unwrap().as_raw()
    else {
        unreachable!()
    };
    // GPUI owns the NSView for at least the duration of this borrow.
    let view = unsafe { handle.ns_view.cast::<NSView>().as_ref() };
    view.window().unwrap()
}

pub fn options(cx: &App, width: f32, height: f32) -> WindowOptions {
    NSApplication::sharedApplication(MainThreadMarker::new().unwrap())
        .setActivationPolicy(NSApplicationActivationPolicy::Accessory);
    let bounds = Bounds::centered(None, size(px(width), px(height)), cx);
    WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(bounds)),
        titlebar: None,
        // Nonactivating NSPanel keeps the previous app active on dismissal.
        kind: WindowKind::PopUp,
        window_background: WindowBackgroundAppearance::Transparent,
        show: false,
        focus: false,
        is_movable: false,
        is_resizable: false,
        is_minimizable: false,
        ..Default::default()
    }
}

pub fn configure(window: &Window, label: bool) {
    let w = native(window);
    w.setCollectionBehavior(
        Behavior::CanJoinAllSpaces
            | Behavior::FullScreenAuxiliary
            | Behavior::Transient
            | Behavior::IgnoresCycle,
    );
    w.setLevel(if label { 26 } else { 25 });
    w.setHidesOnDeactivate(false);
    w.setMovable(!label);
    w.setIgnoresMouseEvents(label);
}

pub fn place(window: &Window, label: bool) {
    let w = native(window);
    if let Some(display) = NSScreen::mainScreen(MainThreadMarker::new().unwrap()) {
        let rect = display.visibleFrame();
        let size = w.frame().size;
        let x = rect.origin.x + (rect.size.width - size.width) * 0.5;
        let y = rect.origin.y + rect.size.height
            - if label {
                24.
            } else {
                ((rect.size.height - size.height) * 0.40).max(0.)
            };
        w.setFrameTopLeftPoint(NSPoint::new(x.round(), y.round()));
    }
}

pub fn panel_surface() -> Div {
    div()
        .size_full()
        .bg(rgb(BG))
        .text_color(rgb(INK))
        .text_size(px(14.))
        .rounded_xl()
        .overflow_hidden()
        .border_1()
        .border_color(rgb(0x39404e))
}

pub fn text_line(text: impl Into<SharedString>, color: u32, size: f32) -> Div {
    div()
        .truncate()
        .text_size(px(size))
        .text_color(rgb(color))
        .child(text.into())
}

// GPUI normally keeps loaded resources for the process lifetime. Limit the
// number of decoded previews, including their Metal atlas allocations.
pub struct Previews {
    inner: Entity<RetainAllImageCache>,
    order: std::collections::VecDeque<Resource>,
}

impl Previews {
    pub fn new(cx: &mut App) -> Entity<Self> {
        let inner = RetainAllImageCache::new(cx);
        cx.new(|_| Self {
            inner,
            order: Default::default(),
        })
    }
}

impl ImageCache for Previews {
    fn load(
        &mut self,
        resource: &Resource,
        w: &mut Window,
        cx: &mut App,
    ) -> Option<Result<std::sync::Arc<RenderImage>, ImageCacheError>> {
        if let Some(ix) = self.order.iter().position(|key| key == resource) {
            self.order.remove(ix);
        } else if self.order.len() >= 32 {
            if let Some(old) = self.order.pop_front() {
                self.inner.update(cx, |cache, cx| cache.remove(&old, w, cx));
            }
        }
        self.order.push_back(resource.clone());
        self.inner
            .update(cx, |cache, cx| cache.load(resource, w, cx))
    }
}
