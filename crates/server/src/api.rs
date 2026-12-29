use crate::{
    automation,
    firefox::Bridge,
    mac::{self, App},
    tmux::Pane,
};
use anyhow::{ensure, Result};
use axum::{
    extract::{Query, State},
    http::StatusCode,
    routing::{get, post},
    Json, Router,
};
use command_core::{root, Action, Op, Outcome, Snapshot, Space};
use serde::Deserialize;
use std::{
    collections::{HashMap, HashSet},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, RwLock,
    },
    time::Duration,
};
use tokio::sync::watch;

#[derive(Clone, Debug)]
pub enum Target {
    App(App),
    Window(App, u32),
    Script(App, String, String),
    Firefox(String, String, String),
    FirefoxTab(App, mac::firefox::Target),
    Pane(Pane, Option<(Box<Target>, String)>),
}

impl Target {
    fn control(self, op: Op) -> Result<()> {
        match self {
            Self::App(app) => app.act(op),
            Self::Window(app, id) => mac::window_action(&app, id, op),
            Self::Script(app, id, url) => automation::action(&app, op, &id, &url),
            Self::Pane(pane, terminal) => {
                if op != Op::Focus {
                    return pane.act(op, None);
                }
                let (terminal, tty) =
                    terminal.ok_or_else(|| anyhow::anyhow!("No matching terminal client"))?;
                pane.act(op, Some(&tty))?;
                terminal.control(op)
            }
            Self::FirefoxTab(app, tab) => tab.act(&app, op),
            Self::Firefox(..) => unreachable!(),
        }
    }
}

#[derive(Default)]
pub struct Published {
    pub snapshot: Snapshot,
    pub targets: HashMap<String, Target>,
}

#[derive(Clone)]
pub struct Hub {
    pub data: Arc<RwLock<Published>>,
    pub space: watch::Sender<Space>,
    pub firefox: Bridge,
    pub refresh: Arc<AtomicBool>,
    pub quit: Arc<AtomicBool>,
    actions: Arc<tokio::sync::Mutex<()>>,
}

impl Hub {
    pub fn new() -> Self {
        Self {
            data: Default::default(),
            space: watch::channel(Space::default()).0,
            firefox: Bridge::default(),
            refresh: Default::default(),
            quit: Default::default(),
            actions: Default::default(),
        }
    }
}

async fn snapshot(State(h): State<Hub>) -> Json<Snapshot> {
    Json(h.data.read().unwrap().snapshot.clone())
}

#[derive(Deserialize)]
struct After {
    after: u64,
}

async fn space(State(h): State<Hub>, Query(q): Query<After>) -> Json<Space> {
    let mut rx = h.space.subscribe();
    let _ = tokio::time::timeout(Duration::from_secs(25), rx.wait_for(|s| s.id != q.after)).await;
    let current = rx.borrow().clone();
    Json(current)
}

async fn act(
    State(h): State<Hub>,
    Json(action): Json<Action>,
) -> Result<Json<Outcome>, StatusCode> {
    let op = action.op;
    if action.ids.is_empty()
        || action.ids.len() > 1024
        || (op == Op::Focus && action.ids.len() != 1)
    {
        return Err(StatusCode::BAD_REQUEST);
    }
    let _guard = h.actions.try_lock().map_err(|_| StatusCode::CONFLICT)?;
    let mut result = Outcome::default();
    let mut seen = HashSet::new();
    for id in action.ids {
        if !seen.insert(id.clone()) {
            continue;
        }
        let target = {
            let data = h.data.read().unwrap();
            data.snapshot
                .items
                .iter()
                .find(|i| {
                    i.id == id
                        && match op {
                            Op::Focus => i.can_focus,
                            Op::Close => i.can_close,
                            Op::ForceQuit => i.kind == command_core::Kind::App && i.can_close,
                        }
                })
                .and_then(|_| data.targets.get(&id))
                .cloned()
        };
        let Some(target) = target else {
            result
                .failures
                .push("Item gone or action unavailable".into());
            continue;
        };
        let response = match target {
            Target::Firefox(key, id, url) => h.firefox.action(&key, id, url, op).await,
            other => tokio::task::spawn_blocking(move || {
                objc2::rc::autoreleasepool(|_| other.control(op))
            })
            .await
            .unwrap_or_else(|_| Err(anyhow::anyhow!("Action interrupted"))),
        };
        match response {
            Ok(()) if op == Op::Focus => {
                // Apple Events may return before the Space animation, or even if
                // the receiving app silently declined. Wait for a new observation.
                let since = command_core::now();
                h.refresh.store(true, Ordering::Relaxed);
                let mut verified = false;
                for _ in 0..40 {
                    tokio::time::sleep(Duration::from_millis(60)).await;
                    let data = h.data.read().unwrap();
                    if data.snapshot.sampled > since
                        && data.snapshot.items.iter().any(|i| i.id == id && i.focused)
                    {
                        verified = true;
                        break;
                    }
                }
                if verified {
                    result.accepted += 1
                } else {
                    result.failures.push(
                        "Could not confirm focus on the requested item. Refresh and retry.".into(),
                    )
                }
            }
            Ok(()) => result.accepted += 1,
            Err(e) => result.failures.push(e.to_string()),
        }
    }
    if op != Op::Focus {
        h.refresh.store(true, Ordering::Relaxed);
    }
    Ok(Json(result))
}

pub fn start(h: Hub) -> Result<()> {
    let path = root().join("api.sock");
    // The main thread holds an exclusive instance lock before removing a dead socket.
    if path.exists() {
        std::fs::remove_file(&path)?;
    }
    let socket = std::os::unix::net::UnixListener::bind(&path)?;
    socket.set_nonblocking(true)?;
    ensure!(
        socket.local_addr()?.as_pathname().is_some(),
        "Unix socket unavailable"
    );
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    std::thread::Builder::new()
        .name("axum".into())
        .spawn(move || {
            let quit = h.quit.clone();
            rt.block_on(async move {
                let socket = tokio::net::UnixListener::from_std(socket).unwrap();
                let routes = Router::new()
                    .route("/v1/space", get(space))
                    .route("/v1/snapshot", get(snapshot))
                    .route("/v1/action", post(act))
                    .with_state(h.clone())
                    .route("/v1/firefox", post(Bridge::receive).with_state(h.firefox));
                let mut term =
                    tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
                        .unwrap();
                let stop = async move {
                    tokio::select! {_=term.recv()=>(),_=tokio::signal::ctrl_c()=>()}
                };
                if let Err(e) = axum::serve(socket, routes)
                    .with_graceful_shutdown(async move {
                        stop.await;
                        h.quit.store(true, Ordering::Relaxed);
                    })
                    .await
                {
                    eprintln!("Server: {e}")
                }
                quit.store(true, Ordering::Relaxed);
            })
        })?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use command_core::{Item, Kind};

    #[tokio::test]
    async fn rejects_ambiguous_focus_and_non_app_force_quit() {
        let h = Hub::new();
        let focus = Action {
            op: Op::Focus,
            ids: vec!["a".into(), "b".into()],
        };
        assert!(matches!(
            act(State(h.clone()), Json(focus)).await,
            Err(StatusCode::BAD_REQUEST)
        ));
        h.data.write().unwrap().snapshot.items.push(Item {
            id: "tab".into(),
            kind: Kind::Tab,
            can_close: true,
            ..Default::default()
        });
        let force = Action {
            op: Op::ForceQuit,
            ids: vec!["tab".into(), "tab".into(), "gone".into()],
        };
        let Json(result) = act(State(h), Json(force)).await.unwrap();
        assert_eq!(result.accepted, 0);
        assert_eq!(result.failures.len(), 2);
    }

    #[tokio::test]
    async fn label_only_wakes_on_space_change() {
        let h = Hub::new();
        h.space.send_replace(Space {
            id: 5,
            ..Default::default()
        });
        let request = space(State(h.clone()), Query(After { after: 5 }));
        tokio::pin!(request);
        h.space.send_modify(|s| s.apps.push("New app".into()));
        assert!(tokio::time::timeout(Duration::from_millis(5), &mut request)
            .await
            .is_err());
        h.space.send_replace(Space {
            id: 9,
            ..Default::default()
        });
        assert_eq!(request.await.0.id, 9);
    }
}
