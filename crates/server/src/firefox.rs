//! Firefox's extension owns live tab IDs. A private native-messaging host relays
//! messages to Axum. Each browser profile has its own expiring command queue.
use crate::{automation::Group, mac::App};
use anyhow::{bail, ensure, Result};
use axum::{extract::State, http::StatusCode, Json};
use base64::{engine::general_purpose::STANDARD, Engine};
use command_core::{Client, Op};
use serde::Deserialize;
use serde_json::{json, Value};
use std::{
    collections::HashMap,
    io::{Read, Write},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex,
    },
    time::{Duration, Instant},
};
use tokio::sync::{mpsc, oneshot};

#[derive(Clone, Default)]
pub struct Bridge {
    profiles: Arc<Mutex<HashMap<String, Profile>>>,
    pub capture: Arc<AtomicBool>,
}

struct Profile {
    touched: Instant,
    pid: i32,
    windows: Vec<Group>,
    shots: HashMap<String, (String, Vec<u8>)>,
    queue: mpsc::Sender<Request>,
    inbox: Arc<tokio::sync::Mutex<mpsc::Receiver<Request>>>,
    pending: HashMap<u64, oneshot::Sender<bool>>,
    sequence: u64,
}
struct Request {
    id: String,
    url: String,
    op: Op,
    reply: oneshot::Sender<bool>,
}

#[derive(Deserialize)]
pub struct Message {
    profile: String,
    pid: i32,
    #[serde(flatten)]
    data: Data,
}
#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum Data {
    Inventory {
        windows: Vec<Group>,
    },
    Preview {
        id: String,
        url: String,
        jpeg: String,
    },
    Poll,
    Result {
        sequence: u64,
        ok: bool,
    },
}

impl Bridge {
    fn policy(&self) -> Json<Value> {
        Json(json!({"capture":self.capture.load(Ordering::Relaxed)}))
    }

    pub async fn receive(
        State(bridge): State<Self>,
        Json(msg): Json<Message>,
    ) -> Result<Json<Value>, StatusCode> {
        let inbox = {
            let mut profiles = bridge.profiles.lock().unwrap();
            if msg.profile.len() > 64 || msg.pid <= 0 {
                return Err(StatusCode::BAD_REQUEST);
            }
            if let Data::Inventory { windows } = msg.data {
                let state = profiles.entry(msg.profile).or_insert_with(|| {
                    let (queue, rx) = mpsc::channel(16);
                    Profile {
                        touched: Instant::now(),
                        pid: msg.pid,
                        windows: vec![],
                        shots: HashMap::new(),
                        queue,
                        inbox: Arc::new(tokio::sync::Mutex::new(rx)),
                        pending: HashMap::new(),
                        sequence: 0,
                    }
                });
                state.windows = windows;
                state.touched = Instant::now();
                return Ok(bridge.policy());
            }
            let p = profiles
                .get_mut(&msg.profile)
                .ok_or(StatusCode::NOT_FOUND)?;
            p.touched = Instant::now();
            match msg.data {
                Data::Preview { id, url, jpeg } => {
                    let bytes = STANDARD.decode(jpeg).map_err(|_| StatusCode::BAD_REQUEST)?;
                    if bytes.len() > 250_000
                        || !bytes.starts_with(&[255, 216, 255])
                        || p.shots.len() >= 8
                    {
                        return Err(StatusCode::BAD_REQUEST);
                    }
                    p.shots.insert(id, (url, bytes));
                    return Ok(bridge.policy());
                }
                Data::Result { sequence, ok } => {
                    if let Some(reply) = p.pending.remove(&sequence) {
                        let _ = reply.send(ok);
                    }
                    return Ok(bridge.policy());
                }
                Data::Poll => p.inbox.clone(),
                _ => unreachable!(),
            }
        };
        let mut rx = inbox.lock().await;
        let Ok(Some(req)) = tokio::time::timeout(Duration::from_secs(20), rx.recv()).await else {
            return Ok(bridge.policy());
        };
        if req.reply.is_closed() {
            return Ok(bridge.policy());
        }
        let mut profiles = bridge.profiles.lock().unwrap();
        let p = profiles
            .get_mut(&msg.profile)
            .ok_or(StatusCode::NOT_FOUND)?;
        p.pending.retain(|_, r| !r.is_closed());
        p.sequence += 1;
        p.pending.insert(p.sequence, req.reply);
        Ok(Json(
            json!({"sequence":p.sequence,"id":req.id,"url":req.url,"op":req.op}),
        ))
    }

    pub fn drain(&self, apps: &[App]) -> Vec<Browser> {
        let mut profiles = self.profiles.lock().unwrap();
        profiles.retain(|_, p| p.touched.elapsed().as_secs() < 50);
        profiles
            .iter_mut()
            .filter_map(|(key, p)| {
                let app = apps
                    .iter()
                    .find(|a| a.pid == p.pid && a.bundle.to_lowercase().contains("mozilla"))?;
                Some(Browser {
                    app: app.clone(),
                    key: key.clone(),
                    groups: p.windows.clone(),
                    shots: std::mem::take(&mut p.shots),
                })
            })
            .collect()
    }

    pub async fn action(&self, key: &str, id: String, url: String, op: Op) -> Result<()> {
        let (tx, rx) = oneshot::channel();
        {
            let profiles = self.profiles.lock().unwrap();
            let Some(p) = profiles.get(key) else {
                bail!("Firefox disconnected")
            };
            p.queue
                .try_send(Request {
                    id,
                    url,
                    op,
                    reply: tx,
                })
                .map_err(|_| anyhow::anyhow!("Firefox busy"))?;
        }
        ensure!(
            tokio::time::timeout(Duration::from_secs(3), rx).await??,
            "Tab changed or action declined"
        );
        Ok(())
    }
}

pub struct Browser {
    pub app: App,
    pub key: String,
    pub groups: Vec<Group>,
    pub shots: HashMap<String, (String, Vec<u8>)>,
}

// Firefox may launch the host through a helper. Walk ancestry to the real app.
fn parent_browser() -> Result<i32> {
    use objc2_app_kit::NSRunningApplication;
    let mut pid = unsafe { libc::getppid() };
    for _ in 0..8 {
        if pid <= 1 {
            break;
        }
        if let Some(app) = NSRunningApplication::runningApplicationWithProcessIdentifier(pid) {
            if app
                .bundleIdentifier()
                .is_some_and(|b| b.to_string().to_lowercase().starts_with("org.mozilla."))
                && app.activationPolicy() == objc2_app_kit::NSApplicationActivationPolicy::Regular
            {
                return Ok(pid);
            }
        }
        let mut info: libc::proc_bsdinfo = unsafe { std::mem::zeroed() };
        if unsafe {
            libc::proc_pidinfo(
                pid,
                libc::PROC_PIDTBSDINFO,
                0,
                (&mut info as *mut libc::proc_bsdinfo).cast(),
                std::mem::size_of_val(&info) as i32,
            )
        } <= 0
        {
            break;
        }
        pid = info.pbi_ppid as i32;
    }
    bail!("Firefox parent unavailable")
}

pub fn host() -> Result<()> {
    let pid = objc2::rc::autoreleasepool(|_| parent_browser())?;
    let client = Client::new()?;
    let mut input = std::io::stdin().lock();
    let (tx, rx) = std::sync::mpsc::sync_channel::<Vec<u8>>(8);
    std::thread::spawn(move || {
        let mut output = std::io::stdout().lock();
        for bytes in rx {
            if output
                .write_all(&(bytes.len() as u32).to_ne_bytes())
                .and_then(|_| output.write_all(&bytes))
                .and_then(|_| output.flush())
                .is_err()
            {
                break;
            }
        }
    });
    let mut header = [0u8; 4];
    while input.read_exact(&mut header).is_ok() {
        let len = u32::from_ne_bytes(header) as usize;
        ensure!(len <= 2_000_000, "Oversized message");
        let mut data = vec![0; len];
        input.read_exact(&mut data)?;
        let mut msg: Value = serde_json::from_slice(&data)?;
        msg["pid"] = json!(pid);
        let data = serde_json::to_vec(&msg)?;
        if msg["type"] == "poll" {
            let client = client.clone();
            let tx = tx.clone();
            std::thread::spawn(move || {
                let _ = tx.send(
                    client
                        .firefox(&data)
                        .unwrap_or_else(|_| br#"{"retry":true}"#.to_vec()),
                );
            });
        } else {
            let reply = client.firefox(&data)?;
            if msg["type"] == "inventory" {
                let mut policy: Value = serde_json::from_slice(&reply)?;
                policy["type"] = json!("policy");
                tx.send(serde_json::to_vec(&policy)?)?;
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn browser_must_acknowledge_the_exact_request() {
        let bridge = Bridge::default();
        let send = |data| {
            Bridge::receive(
                State(bridge.clone()),
                Json(Message {
                    profile: "fixture".into(),
                    pid: 12,
                    data,
                }),
            )
        };
        let _ = send(Data::Inventory { windows: vec![] }).await.unwrap();
        let action = bridge.action(
            "fixture",
            "12".into(),
            "https://example.org".into(),
            Op::Focus,
        );
        let agent = async {
            let Json(request) = send(Data::Poll).await.unwrap();
            assert_eq!(request["id"], "12");
            assert_eq!(request["op"], "focus");
            let _ = send(Data::Result {
                sequence: request["sequence"].as_u64().unwrap(),
                ok: true,
            })
            .await
            .unwrap();
        };
        let (result, _) = tokio::join!(action, agent);
        result.unwrap();
    }
}
