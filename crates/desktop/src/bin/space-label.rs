use command_core::{Client, Space};
use command_desktop::*;
use gpui::{prelude::*, *};
use std::time::Duration;

struct Label {
    space: Space,
    generation: u64,
}

impl Label {
    fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        configure(window, true);
        let (tx, rx) = async_channel::bounded(1);
        let preview = std::env::args().any(|arg| arg == "--preview");
        std::thread::spawn(move || {
            let client = Client::new().expect("local client");
            let mut last = 0;
            loop {
                match client.space(last) {
                    Ok(space) => {
                        if space.id != last
                            && (last != 0 || preview)
                            && tx.send_blocking(space.clone()).is_err()
                        {
                            break;
                        }
                        last = space.id;
                    }
                    Err(_) => std::thread::sleep(Duration::from_secs(3)),
                }
            }
        });
        cx.spawn_in(window, async move |view, cx| {
            while let Ok(space) = rx.recv().await {
                if view
                    .update_in(cx, |this, w, cx| this.show(space, w, cx))
                    .is_err()
                {
                    break;
                }
            }
        })
        .detach();
        Self {
            space: Space::default(),
            generation: 0,
        }
    }

    fn show(&mut self, space: Space, window: &mut Window, cx: &mut Context<Self>) {
        self.space = space;
        self.generation += 1;
        let generation = self.generation;
        place(window, true);
        let panel = native(window);
        panel.setAlphaValue(1.);
        panel.orderFrontRegardless();
        cx.notify();
        cx.spawn_in(window, async move |view, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(1400))
                .await;
            for step in 1..=12 {
                cx.background_executor()
                    .timer(Duration::from_millis(25))
                    .await;
                if !view
                    .update_in(cx, |this, w, _| {
                        if this.generation != generation {
                            return false;
                        }
                        let panel = native(w);
                        panel.setAlphaValue(1. - step as f64 / 12.);
                        if step == 12 {
                            panel.orderOut(None)
                        }
                        true
                    })
                    .unwrap_or(false)
                {
                    break;
                }
            }
        })
        .detach();
    }
}

impl Render for Label {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let apps = &self.space.apps;
        let listing = if apps.is_empty() {
            "No visible windows".into()
        } else {
            apps.join("   ·   ")
        };
        panel_surface()
            .bg(rgba(0x14181ff5))
            .flex()
            .flex_col()
            .justify_center()
            .px_5()
            .gap_1()
            .child(
                div()
                    .flex()
                    .justify_between()
                    .items_center()
                    .child(
                        text_line(self.space.label.clone(), TEAL, 16.)
                            .font_weight(FontWeight::SEMIBOLD),
                    )
                    .child(text_line(
                        format!(
                            "{} {}",
                            apps.len(),
                            if apps.len() == 1 { "app" } else { "apps" }
                        ),
                        MUTED,
                        12.,
                    )),
            )
            .child(
                div()
                    .text_size(px(15.))
                    .line_height(px(21.))
                    .line_clamp(2)
                    .child(listing),
            )
    }
}

fn main() {
    Application::new().run(|cx| {
        cx.open_window(options(cx, 570., 100.), |window, cx| {
            cx.new(|cx| Label::new(window, cx))
        })
        .unwrap();
    });
}
