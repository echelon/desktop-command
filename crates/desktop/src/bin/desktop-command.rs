use command_core::{
    now, root,
    search::{Index, View},
    Action, Client, Item, Kind, Op, Snapshot, Time,
};
use command_desktop::*;
use global_hotkey::{hotkey::HotKey, GlobalHotKeyEvent, GlobalHotKeyManager, HotKeyState};
use gpui::{prelude::*, *};
use std::{collections::HashSet, time::Duration};

struct Palette {
    _manager: GlobalHotKeyManager,
    client: Client,
    focus: FocusHandle,
    scroll: UniformListScrollHandle,
    previews: Entity<Previews>,
    browser: Option<String>,
    snapshot: Snapshot,
    index: Index,
    view: View,
    query: String,
    rows: Vec<usize>,
    cursor: usize,
    anchor: Option<usize>,
    checked: HashSet<String>,
    review: Vec<usize>,
    force: bool,
    status: String,
    visible: bool,
    busy: bool,
    generation: u64,
    show_info: bool,
}

fn age(t: Option<Time>) -> String {
    let Some(t) = t else { return "Unseen".into() };
    match now().saturating_sub(t) / 1000 {
        0..=10 => "Now".into(),
        n @ 11..60 => format!("{n}s ago"),
        n @ 60..3600 => format!("{}m ago", n / 60),
        n @ 3600..86400 => format!("{}h ago", n / 3600),
        n => format!("{}d ago", n / 86400),
    }
}

fn accent(kind: Kind) -> u32 {
    match kind {
        Kind::Tab => BLUE,
        Kind::App => 0xeab880,
        Kind::Window => 0xc4afff,
        Kind::Terminal | Kind::Pane => TEAL,
    }
}

fn thumbnail(item: &Item, large: bool, cache: &Entity<Previews>) -> Div {
    let frame = div()
        .flex()
        .items_center()
        .justify_center()
        .rounded_md()
        .overflow_hidden()
        .bg(rgb(0x10141b))
        .flex_none()
        .when(large, |d| d.w_full().h(px(195.)))
        .when(!large, |d| d.w(px(65.)).h(px(43.)));
    if let Some(name) = item.preview.as_ref() {
        return frame.child(
            img(root().join("previews").join(name))
                .image_cache(cache)
                .size_full()
                .object_fit(ObjectFit::Contain),
        );
    }
    let monogram = match item.kind {
        Kind::Pane | Kind::Terminal => ">_".to_string(),
        _ => item.app.chars().take(2).collect::<String>().to_uppercase(),
    };
    frame
        .flex_col()
        .gap_3()
        .child(
            div()
                .bg(rgb(0x252d3a))
                .rounded_md()
                .flex()
                .items_center()
                .justify_center()
                .size(px(if large { 60. } else { 32. }))
                .child(
                    text_line(monogram, accent(item.kind), if large { 23. } else { 12. })
                        .font_weight(FontWeight::BOLD),
                ),
        )
        .when(large, |d| d.child(text_line("No preview yet", MUTED, 12.)))
}

fn control(id: &'static str, label: impl Into<SharedString>, fg: u32, bg: u32) -> Stateful<Div> {
    div()
        .id(id)
        .px_3()
        .h(px(32.))
        .flex()
        .items_center()
        .justify_center()
        .rounded_md()
        .cursor_pointer()
        .bg(rgb(bg))
        .hover(|s| s.bg(rgb(0x374658)).text_color(rgb(INK)))
        .text_color(rgb(fg))
        .text_size(px(13.))
        .font_weight(FontWeight::MEDIUM)
        .child(label.into())
}

impl Palette {
    fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        configure(window, false);
        let manager = GlobalHotKeyManager::new().expect("global hotkeys");
        let shortcut =
            std::env::var("DESKTOP_COMMAND_HOTKEY").unwrap_or_else(|_| "Control+Alt+Space".into());
        let hotkey: HotKey = shortcut.parse().expect("invalid DESKTOP_COMMAND_HOTKEY");
        manager
            .register(hotkey)
            .expect("Shortcut unavailable. Set DESKTOP_COMMAND_HOTKEY to another combination.");
        let (tx, rx) = async_channel::bounded(1);
        if std::env::args().any(|arg| arg == "--show") {
            let _ = tx.try_send(());
        }
        GlobalHotKeyEvent::set_event_handler(Some(move |event: GlobalHotKeyEvent| {
            if event.state == HotKeyState::Pressed && event.id == hotkey.id() {
                let _ = tx.try_send(());
            }
        }));
        cx.spawn_in(window, async move |view, cx| {
            while rx.recv().await.is_ok() {
                if view
                    .update_in(cx, |this, w, cx| {
                        if this.visible {
                            this.hide(w)
                        } else {
                            this.show(w, cx)
                        }
                    })
                    .is_err()
                {
                    break;
                }
            }
        })
        .detach();
        // Keep the panel on all Spaces when the destination takes key focus.
        // The global shortcut and Esc are the explicit dismissal controls.
        Self {
            _manager: manager,
            client: Client::new().unwrap(),
            focus: cx.focus_handle(),
            scroll: UniformListScrollHandle::new(),
            previews: Previews::new(cx),
            browser: None,
            snapshot: Snapshot::default(),
            index: Index::default(),
            view: View::Recent,
            query: String::new(),
            rows: vec![],
            cursor: 0,
            anchor: None,
            checked: HashSet::new(),
            review: vec![],
            force: false,
            status: String::new(),
            visible: false,
            busy: false,
            generation: 0,
            show_info: false,
        }
    }

    fn show(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        self.visible = true;
        self.review.clear();
        self.query.clear();
        self.checked.clear();
        self.status.clear();
        self.anchor = None;
        self.view = View::Recent;
        self.browser = None;
        self.show_info = false;
        self.rows.clear(); // Never allow actions against the last invocation while loading.
        self.cursor = 0;
        place(w, false);
        native(w).orderFrontRegardless();
        native(w).makeKeyAndOrderFront(None);
        self.focus.focus(w);
        self.refresh(w, cx, false);
    }

    fn hide(&mut self, w: &mut Window) {
        self.visible = false;
        self.generation += 1;
        native(w).orderOut(None);
    }

    fn refresh(&mut self, w: &mut Window, cx: &mut Context<Self>, delayed: bool) {
        self.generation += 1;
        let generation = self.generation;
        let client = self.client.clone();
        cx.spawn_in(w, async move |view, cx| {
            if delayed {
                cx.background_executor()
                    .timer(Duration::from_millis(950))
                    .await
            }
            let result = cx
                .background_executor()
                .spawn(async move { client.snapshot() })
                .await;
            let _ = view.update(cx, |this, cx| {
                if this.generation != generation || this.busy || !this.review.is_empty() {
                    return;
                }
                match result {
                    Ok(snapshot) => {
                        let anchor = this.anchor.map(|ix| this.snapshot.items[ix].id.clone());
                        this.anchor =
                            anchor.and_then(|id| snapshot.items.iter().position(|i| i.id == id));
                        this.index = Index::new(&snapshot);
                        this.snapshot = snapshot;
                        this.checked.retain(|id| {
                            this.snapshot
                                .items
                                .iter()
                                .any(|i| &i.id == id && i.can_close)
                        });
                        if !delayed {
                            this.status.clear()
                        }
                        this.rebuild();
                    }
                    Err(_) => {
                        this.status =
                            "Server unavailable · Start command-server, then press ⌘R".into();
                        this.snapshot = Snapshot::default();
                        this.index = Index::default();
                        this.rows.clear();
                        this.anchor = None;
                        this.checked.clear();
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn selected(&self) -> Option<usize> {
        self.rows.get(self.cursor).copied()
    }

    fn rebuild(&mut self) {
        self.rows = self
            .index
            .results(&self.snapshot, self.view, &self.query, self.anchor);
        if let Some(browser) = &self.browser {
            self.rows
                .retain(|&i| self.snapshot.items[i].app == *browser);
        }
        self.cursor = 0;
        self.scroll.scroll_to_item(0, ScrollStrategy::Top);
    }

    fn navigate(&mut self, next: View) {
        if !self.review.is_empty() {
            return;
        }
        self.anchor = if next == View::Related {
            self.selected()
        } else {
            None
        };
        if next == View::Related {
            self.query.clear()
        }
        self.view = next;
        self.browser = None;
        self.status.clear();
        self.show_info = false;
        self.rebuild();
    }

    fn unavailable(&self, ix: usize, fallback: &str) -> String {
        let item = &self.snapshot.items[ix];
        if item.kind != Kind::Tab {
            return fallback.into();
        }
        if item.detail.is_empty() {
            format!("{} tab changed · Press ⌘R to refresh", item.app)
        } else {
            item.detail.clone()
        }
    }

    fn toggle(&mut self, ix: usize) {
        let item = &self.snapshot.items[ix];
        if !item.can_close {
            self.status = self.unavailable(ix, "Close unavailable for this item");
            return;
        }
        if !self.checked.remove(&item.id) {
            self.checked.insert(item.id.clone());
        }
    }

    fn begin_close(&mut self) {
        if self.busy {
            return;
        }
        self.force = false;
        self.review = if self.checked.is_empty() {
            self.selected()
                .filter(|&i| self.snapshot.items[i].can_close)
                .into_iter()
                .collect()
        } else {
            self.snapshot
                .items
                .iter()
                .enumerate()
                .filter(|(_, item)| item.can_close && self.checked.contains(&item.id))
                .map(|(ix, _)| ix)
                .collect()
        };
        if self.review.is_empty() {
            self.status = self
                .selected()
                .map(|ix| self.unavailable(ix, "Close unavailable for this item"))
                .unwrap_or_default()
        }
    }

    fn submit(&mut self, op: Op, w: &mut Window, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        let indices = if op != Op::Focus {
            std::mem::take(&mut self.review)
        } else {
            self.selected()
                .filter(|&i| self.snapshot.items[i].can_focus)
                .into_iter()
                .collect()
        };
        if indices.is_empty() {
            self.status = self
                .selected()
                .map(|ix| {
                    self.unavailable(
                        ix,
                        "Focus unavailable · Check permissions or terminal attachment",
                    )
                })
                .unwrap_or_default();
            cx.notify();
            return;
        }
        self.busy = true;
        self.status = if op != Op::Focus {
            "Sending close requests…"
        } else {
            "Switching…"
        }
        .into();
        if op == Op::Focus {
            // Give the previous app its keyboard back. Showing a nonactivating
            // panel without making it key lets the destination receive typing.
            let panel = native(w);
            panel.orderOut(None);
            panel.orderFrontRegardless();
        }
        let ids: Vec<_> = indices
            .iter()
            .map(|&ix| self.snapshot.items[ix].id.clone())
            .collect();
        let focused = ids[0].clone();
        let client = self.client.clone();
        let generation = self.generation;
        cx.spawn_in(w, async move |view, cx| {
            let (response, updated) = cx
                .background_executor()
                .spawn(async move {
                    let result = client.act(&Action { op, ids });
                    let updated = if op == Op::Focus {
                        client.snapshot().ok()
                    } else {
                        None
                    };
                    (result, updated)
                })
                .await;
            let _ = view.update_in(cx, |this, w, cx| {
                this.busy = false;
                if generation != this.generation {
                    return;
                }
                match response {
                    Ok(result) if op == Op::Focus => {
                        if let Some(snapshot) = updated {
                            // Keep the view, search, cursor and checked IDs stable for
                            // repeated visits. Only replace observations of live items.
                            this.snapshot.current = snapshot.current;
                            this.snapshot.spaces = snapshot.spaces;
                            let mut by_id: std::collections::HashMap<_, _> = snapshot
                                .items
                                .into_iter()
                                .map(|i| (i.id.clone(), i))
                                .collect();
                            for old in &mut this.snapshot.items {
                                if let Some(new) = by_id.remove(&old.id) {
                                    *old = new
                                } else {
                                    old.focused = false;
                                    if old.kind == Kind::Tab {
                                        old.detail.clear()
                                    }
                                    old.can_focus = false;
                                    old.can_close = false
                                }
                            }
                            this.index = Index::new(&this.snapshot);
                        }
                        this.status = if let Some(error) = result.failures.first() {
                            error.clone()
                        } else {
                            let title = this
                                .snapshot
                                .items
                                .iter()
                                .find(|i| i.id == focused)
                                .map(|i| i.title.as_str())
                                .unwrap_or("Target");
                            format!(
                                "Focused on {}  ·  {}",
                                this.snapshot.label(this.snapshot.current),
                                title
                            )
                        };
                        native(w).orderFrontRegardless();
                    }
                    Ok(result) => {
                        this.status = if let Some(failure) = result.failures.first() {
                            format!(
                                "{} sent · {} failed · {failure}",
                                result.accepted,
                                result.failures.len()
                            )
                        } else {
                            format!("{} close requests sent", result.accepted)
                        };
                        this.checked.clear();
                        this.refresh(w, cx, true);
                    }
                    Err(_) => {
                        this.status = "Couldn’t verify the result · Press ⌘R to refresh".into()
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn key(&mut self, event: &KeyDownEvent, w: &mut Window, cx: &mut Context<Self>) {
        let k = &event.keystroke;
        let cmd = k.modifiers.platform;
        let key = k.key.as_str();
        if !self.review.is_empty() {
            if key == "escape" {
                self.review.clear()
            } else if key == "enter" && cmd && !event.is_held {
                self.submit(if self.force { Op::ForceQuit } else { Op::Close }, w, cx)
            }
            cx.notify();
            return;
        }
        match key {
            "escape" if !self.checked.is_empty() => self.checked.clear(),
            "escape" if !self.query.is_empty() => {
                self.query.clear();
                self.rebuild()
            }
            "escape" => self.hide(w),
            "enter" => self.submit(Op::Focus, w, cx),
            "q" if cmd => cx.quit(),
            "r" if cmd => self.refresh(w, cx, false),
            "v" if cmd => {
                if let Some(s) = cx.read_from_clipboard().and_then(|i| i.text()) {
                    self.query.extend(s.chars().take(512));
                    self.rebuild()
                }
            }
            "a" if cmd => {
                self.checked = self
                    .rows
                    .iter()
                    .map(|&i| &self.snapshot.items[i])
                    .filter(|i| i.can_close)
                    .map(|i| i.id.clone())
                    .collect();
            }
            "backspace" | "delete" if cmd => self.begin_close(),
            "backspace" => {
                if k.modifiers.alt {
                    self.query.clear()
                } else {
                    self.query.pop();
                }
                self.rebuild()
            }
            "space" if cmd || k.modifiers.control => {
                if let Some(ix) = self.selected() {
                    self.toggle(ix)
                }
            }
            "tab" => {
                let i = View::ALL.iter().position(|&v| v == self.view).unwrap_or(0);
                self.navigate(View::ALL[(i + if k.modifiers.shift { 8 } else { 1 }) % 9])
            }
            "up" | "down" | "pageup" | "pagedown" | "home" | "end" => {
                let end = self.rows.len().saturating_sub(1);
                self.cursor = match key {
                    "up" => self.cursor.saturating_sub(1),
                    "down" => (self.cursor + 1).min(end),
                    "pageup" => self.cursor.saturating_sub(7),
                    "pagedown" => (self.cursor + 7).min(end),
                    "home" => 0,
                    _ => end,
                };
                self.scroll
                    .scroll_to_item(self.cursor, ScrollStrategy::Center);
            }
            _ if cmd => {
                if let Ok(i @ 1..=9) = key.parse::<usize>() {
                    self.navigate(View::ALL[i - 1])
                }
            }
            _ if !k.modifiers.control => {
                if let Some(c) = k
                    .key_char
                    .as_ref()
                    .filter(|s| !s.chars().any(char::is_control))
                {
                    self.query.push_str(c);
                    self.rebuild()
                } else if key == "space" {
                    self.query.push(' ');
                    self.rebuild()
                }
            }
            _ => {}
        }
        cx.notify();
    }

    fn browsers(&self, cx: &Context<Self>) -> Div {
        let mut counts = std::collections::BTreeMap::new();
        for item in self.snapshot.items.iter().filter(|i| i.kind == Kind::Tab) {
            *counts.entry(item.app.clone()).or_insert(0usize) += 1;
        }
        let total = counts.values().sum::<usize>();
        let buttons = std::iter::once((None, total))
            .chain(counts.into_iter().map(|(name, n)| (Some(name), n)))
            .enumerate()
            .map(|(ix, (browser, n))| {
                let active = self.browser == browser;
                let label = format!("{}  ·  {n}", browser.as_deref().unwrap_or("All browsers"));
                div()
                    .id(("browser", ix))
                    .cursor_pointer()
                    .rounded_md()
                    .flex_none()
                    .px_3()
                    .py_1()
                    .bg(rgb(if active { 0x26374d } else { BG }))
                    .hover(|style| style.bg(rgb(LINE)))
                    .child(text_line(label, if active { BLUE } else { MUTED }, 12.))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.browser = browser.clone();
                        this.rebuild();
                        cx.notify();
                    }))
            });
        div()
            .px_3()
            .py_2()
            .flex_none()
            .border_b_1()
            .border_color(rgb(LINE))
            .child(
                div()
                    .id("browser-filters")
                    .flex()
                    .items_center()
                    .gap_1()
                    .overflow_x_scroll()
                    .children(buttons),
            )
    }

    fn header(&self, cx: &Context<Self>) -> Div {
        let placeholder = if self.view == View::Related {
            self.anchor
                .map(|i| format!("Related to {}", self.snapshot.items[i].title))
                .unwrap_or_else(|| "Select an item to find related work".into())
        } else {
            "Search apps, tabs, commands, URLs or desktops".into()
        };
        let label = if self.query.is_empty() {
            placeholder
        } else {
            self.query.clone()
        };
        let nav = View::ALL.into_iter().enumerate().map(|(n, view)| {
            let active = self.view == view;
            div()
                .id(("filter", n))
                .cursor_pointer()
                .h(px(30.))
                .px_3()
                .flex()
                .items_center()
                .rounded_md()
                .text_size(px(13.))
                .text_color(rgb(if active { TEAL } else { MUTED }))
                .when(active, |d| d.bg(rgb(0x223935)))
                .hover(|s| s.bg(rgb(0x2c3744)).text_color(rgb(INK)))
                .child(view.label())
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.navigate(view);
                    cx.notify()
                }))
        });
        div()
            .flex_none()
            .flex()
            .flex_col()
            .px_5()
            .pt_4()
            .pb_3()
            .gap_3()
            .border_b_1()
            .border_color(rgb(LINE))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_3()
                    .h(px(36.))
                    .child(text_line("⌕", TEAL, 30.).cursor_move().on_mouse_down(
                        MouseButton::Left,
                        |_, w, _| {
                            let panel = native(w);
                            if let Some(event) = panel.currentEvent() {
                                panel.performWindowDragWithEvent(&event)
                            }
                        },
                    ))
                    .child(
                        text_line(label, if self.query.is_empty() { MUTED } else { INK }, 20.)
                            .flex_1()
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(|this, _, w, _| {
                                    let panel = native(w);
                                    panel.makeKeyWindow();
                                    this.focus.focus(w);
                                    if let Some(event) = panel.currentEvent() {
                                        panel.performWindowDragWithEvent(&event)
                                    }
                                }),
                            ),
                    )
                    .child(text_line(
                        format!("{} results", self.rows.len()),
                        MUTED,
                        13.,
                    ))
                    .child(
                        control(
                            "info",
                            format!(
                                "{}{}",
                                self.snapshot.label(self.snapshot.current),
                                if self.snapshot.notices.is_empty() {
                                    ""
                                } else {
                                    "   •"
                                }
                            ),
                            TEAL,
                            0x23322f,
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.show_info = !this.show_info;
                            cx.notify()
                        })),
                    )
                    .child(
                        control("hide", "Esc", MUTED, LINE)
                            .on_click(cx.listener(|this, _, w, _| this.hide(w))),
                    ),
            )
            .child(div().flex().gap_1().items_center().children(nav))
    }

    fn row(&self, pos: usize, cx: &Context<Self>) -> Div {
        let ix = self.rows[pos];
        let item = &self.snapshot.items[ix];
        let selected = self.cursor == pos;
        let checked = self.checked.contains(&item.id);
        let accent = accent(item.kind);
        let location = item
            .spaces
            .first()
            .map(|&id| self.snapshot.label(id))
            .unwrap_or_default();
        let app = if item.kind == Kind::App {
            item.detail.clone()
        } else {
            item.app.clone()
        };
        let detail = [item.kind.label(), &app, &location]
            .into_iter()
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join("  ·  ");
        let time = if self.view == View::Trail {
            self.snapshot
                .history
                .iter()
                .find(|s| s.from == item.id)
                .map(|s| s.at)
        } else {
            item.times.used
        };
        div().px_2().py(px(2.)).h(px(66.)).child(
            div()
                .id(("row", pos))
                .flex()
                .items_center()
                .gap_3()
                .size_full()
                .px_3()
                .rounded_lg()
                .bg(rgb(if selected { 0x273647 } else { BG }))
                .border_1()
                .border_color(rgb(if selected { 0x405879 } else { BG }))
                .when(!selected, |d| d.hover(|s| s.bg(rgb(0x1f2630))))
                .cursor_pointer()
                .on_click(cx.listener(move |this, event: &ClickEvent, w, cx| {
                    this.cursor = pos;
                    this.show_info = false;
                    if event.click_count() == 2 {
                        this.submit(Op::Focus, w, cx)
                    }
                    cx.notify();
                }))
                .child(
                    div()
                        .id(("pick", pos))
                        .flex_none()
                        .w(px(17.))
                        .h(px(17.))
                        .rounded_sm()
                        .border_1()
                        .border_color(rgb(if checked {
                            TEAL
                        } else if item.can_close {
                            0x586578
                        } else {
                            LINE
                        }))
                        .bg(rgb(if checked { TEAL } else { BG }))
                        .flex()
                        .items_center()
                        .justify_center()
                        .text_color(rgb(BG))
                        .child(if checked { "✓" } else { "" })
                        .on_click(cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            this.toggle(ix);
                            cx.notify()
                        })),
                )
                .child(thumbnail(item, false, &self.previews))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .gap_1()
                        .child(
                            text_line(item.title.clone(), INK, 14.).font_weight(FontWeight::MEDIUM),
                        )
                        .child(text_line(detail, accent, 12.)),
                )
                .child(text_line(age(time), MUTED, 12.).flex_none()),
        )
    }

    fn details(&self, cx: &Context<Self>) -> Div {
        let panel = div()
            .flex()
            .flex_col()
            .flex_none()
            .w(px(391.))
            .h_full()
            .bg(rgb(PANEL))
            .p_4()
            .gap_3()
            .border_l_1()
            .border_color(rgb(LINE));
        if self.show_info {
            return panel
                .child(text_line("Desktop Command", INK, 18.).font_weight(FontWeight::SEMIBOLD))
                .child(text_line(
                    format!(
                        "{} Spaces   ·   {} items",
                        self.snapshot.spaces.len(),
                        self.snapshot.items.len()
                    ),
                    TEAL,
                    14.,
                ))
                .children(self.snapshot.notices.iter().map(|message| {
                    div()
                        .text_size(px(13.))
                        .text_color(rgb(MUTED))
                        .child(message.clone())
                }))
                .child(div().h(px(1.)).bg(rgb(LINE)))
                .children(
                    [
                        "⌘1–9    Change view",
                        "⌘R    Refresh inventory",
                        "⌃Space    Mark an item",
                        "⌘A    Mark all closable results",
                        "⌘⌫    Review close requests",
                        "⌘Q    Quit switcher",
                    ]
                    .into_iter()
                    .map(|s| text_line(s, MUTED, 13.)),
                )
                .child(
                    control("back", "Back to details", TEAL, LINE).on_click(cx.listener(
                        |this, _, _, cx| {
                            this.show_info = false;
                            cx.notify()
                        },
                    )),
                );
        }
        let Some(ix) = self.selected() else {
            return panel.child(text_line("No selection", MUTED, 15.));
        };
        let item = &self.snapshot.items[ix];
        let times = &item.times;
        let title = if item.kind == Kind::App {
            item.app.clone()
        } else {
            format!("{}   /   {}", item.app, item.kind.label())
        };
        let location = item
            .spaces
            .iter()
            .map(|&s| self.snapshot.label(s))
            .collect::<Vec<_>>()
            .join(" · ");
        let subtitle = item.subtitle();
        let lines = [
            ("Last used", times.used),
            ("Last focused", times.focused),
            ("Last visible", times.visible),
            ("Last change", times.changed),
        ];
        let kind = if item.kind == Kind::App {
            "Quit app"
        } else if item.kind == Kind::Pane {
            "Kill pane"
        } else {
            "Close"
        };
        let can_close = item.can_close || !self.checked.is_empty();
        let close_label = if self.checked.is_empty() {
            kind.to_string()
        } else {
            format!("Close {}", self.checked.len())
        };
        let status = if !item.can_focus && item.kind == Kind::Tab {
            "Read only"
        } else if item.focused {
            "Focused"
        } else if item.visible {
            "On screen"
        } else {
            "Background"
        };
        panel
            .child(thumbnail(item, true, &self.previews))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        text_line(title, accent(item.kind), 13.).font_weight(FontWeight::SEMIBOLD),
                    )
                    .child(text_line(status, MUTED, 12.)),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(
                        text_line(item.title.clone(), INK, 17.).font_weight(FontWeight::SEMIBOLD),
                    )
                    .when(!subtitle.is_empty(), |d| {
                        d.child(text_line(subtitle, MUTED, 13.))
                    })
                    .when(
                        !item.command.is_empty() && item.kind == Kind::Terminal,
                        |d| d.child(text_line(format!("Running  {}", item.command), TEAL, 13.)),
                    )
                    .when(!location.is_empty(), |d| {
                        d.child(text_line(location, MUTED, 13.))
                    }),
            )
            .child(div().h(px(1.)).bg(rgb(LINE)))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .children(lines.into_iter().map(|(label, t)| {
                        div()
                            .flex()
                            .justify_between()
                            .child(text_line(label, MUTED, 13.))
                            .child(text_line(age(t), INK, 13.))
                    })),
            )
            .child(div().flex_1())
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        control(
                            "focus",
                            "Focus  ↵",
                            BG,
                            if item.can_focus { TEAL } else { MUTED },
                        )
                        .flex_1()
                        .on_click(cx.listener(|this, _, w, cx| this.submit(Op::Focus, w, cx))),
                    )
                    .child(
                        control("related", "Related", INK, LINE).on_click(cx.listener(
                            |this, _, _, cx| {
                                this.navigate(View::Related);
                                cx.notify()
                            },
                        )),
                    )
                    .child(
                        control(
                            "close",
                            close_label,
                            if can_close { RED } else { MUTED },
                            if can_close { 0x3c282e } else { LINE },
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.begin_close();
                            cx.notify()
                        })),
                    ),
            )
    }

    fn review_panel(&self, cx: &Context<Self>) -> Div {
        let items = self.review.iter().map(|&ix| {
            let item = &self.snapshot.items[ix];
            div()
                .flex()
                .items_center()
                .gap_4()
                .py_2()
                .border_b_1()
                .border_color(rgb(LINE))
                .child(text_line(item.kind.label(), accent(item.kind), 13.).w(px(90.)))
                .child(text_line(item.title.clone(), INK, 14.).flex_1())
                .child(text_line(item.app.clone(), MUTED, 13.))
        });
        let count = self.review.len();
        let title = if self.force {
            format!("Force quit {count} selected apps?")
        } else {
            format!(
                "Close {count} selected {}?",
                if count == 1 { "item" } else { "items" }
            )
        };
        let warning = if self.force {
            "Apps will stop immediately. Unsaved changes will be lost."
        } else {
            "Quitting an app affects all its windows. Closing a terminal or killing a pane can stop running jobs."
        };
        let apps_only = self
            .review
            .iter()
            .all(|&ix| self.snapshot.items[ix].kind == Kind::App);
        let mut actions = div().flex().justify_end().gap_3();
        if apps_only {
            let mode = if self.force {
                "Use normal quit"
            } else {
                "Switch to force quit"
            };
            actions = actions
                .child(
                    control("mode", mode, RED, PANEL).on_click(cx.listener(|this, _, _, cx| {
                        this.force = !this.force;
                        cx.notify()
                    })),
                )
                .child(div().flex_1());
        }
        let confirm = if self.force {
            "Force quit   ⌘↵"
        } else {
            "Confirm close   ⌘↵"
        };
        let actions = actions
            .child(
                control("cancel", "Cancel   Esc", INK, LINE).on_click(cx.listener(
                    |this, _, _, cx| {
                        this.review.clear();
                        cx.notify()
                    },
                )),
            )
            .child(
                control("confirm", confirm, BG, RED).on_click(cx.listener(|this, _, w, cx| {
                    this.submit(if this.force { Op::ForceQuit } else { Op::Close }, w, cx)
                })),
            );
        div()
            .flex()
            .flex_col()
            .size_full()
            .p_8()
            .gap_4()
            .child(text_line(title, INK, 22.).font_weight(FontWeight::SEMIBOLD))
            .child(text_line(warning, RED, 14.))
            .child(
                div()
                    .id("close-items")
                    .flex_1()
                    .overflow_y_scroll()
                    .children(items),
            )
            .child(actions)
    }
}

impl Render for Palette {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let panel = panel_surface()
            .track_focus(&self.focus)
            .on_key_down(cx.listener(Self::key))
            .flex()
            .flex_col();
        if !self.review.is_empty() {
            return panel.child(self.review_panel(cx));
        }
        let list = div()
            .flex_1()
            .min_h_0()
            .w_full()
            .py_2()
            .when(self.rows.is_empty(), |d| {
                d.flex()
                    .flex_col()
                    .justify_center()
                    .items_center()
                    .gap_3()
                    .child(text_line(
                        if self.snapshot.sampled == 0 {
                            "Waiting for the server"
                        } else if self.view == View::Trail {
                            "No recent switches to open"
                        } else {
                            "No matches"
                        },
                        INK,
                        18.,
                    ))
                    .child(text_line(
                        "Press ⌘R to refresh or choose another view",
                        MUTED,
                        14.,
                    ))
            })
            .when(!self.rows.is_empty(), |d| {
                d.child(
                    uniform_list(
                        "results",
                        self.rows.len(),
                        cx.processor(|this, range: std::ops::Range<usize>, _, cx| {
                            range.map(|pos| this.row(pos, cx)).collect::<Vec<_>>()
                        }),
                    )
                    .track_scroll(self.scroll.clone())
                    .size_full(),
                )
            });
        let hint = if !self.status.is_empty() {
            self.status.clone()
        } else if let Some(ix) = self.selected().filter(|&i| {
            !self.snapshot.items[i].can_focus && self.snapshot.items[i].kind == Kind::Tab
        }) {
            self.unavailable(ix, "")
        } else {
            "↑ ↓   Navigate      ↵   Focus      ⌃Space   Mark      ⌘⌫   Review close      Tab   Views".into()
        };
        panel
            .child(self.header(cx))
            .child(
                div()
                    .flex()
                    .flex_1()
                    .min_h_0()
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .flex_1()
                            .min_w_0()
                            .h_full()
                            .when(self.view == View::Tabs, |d| d.child(self.browsers(cx)))
                            .child(list),
                    )
                    .child(self.details(cx)),
            )
            .child(
                div()
                    .flex_none()
                    .flex()
                    .items_center()
                    .justify_between()
                    .h(px(40.))
                    .border_t_1()
                    .border_color(rgb(LINE))
                    .px_5()
                    .child(
                        text_line(
                            hint,
                            if self.status.starts_with("Focused on") {
                                TEAL
                            } else {
                                MUTED
                            },
                            12.,
                        )
                        .flex_1(),
                    )
                    .child(text_line(
                        if self.checked.is_empty() {
                            format!(
                                "{} {}",
                                self.snapshot.spaces.len(),
                                if self.snapshot.spaces.len() == 1 {
                                    "Space"
                                } else {
                                    "Spaces"
                                }
                            )
                        } else {
                            format!("{} marked", self.checked.len())
                        },
                        TEAL,
                        12.,
                    )),
            )
    }
}

fn main() {
    Application::new().run(|cx| {
        cx.open_window(options(cx, 1040., 670.), |window, cx| {
            cx.new(|cx| Palette::new(window, cx))
        })
        .unwrap();
    });
}
