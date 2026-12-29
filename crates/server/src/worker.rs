//! Bounded work queues and bounded helper lifetimes. Don't let stale scans pile up.
use anyhow::{ensure, Result};
use std::{
    io::Read,
    process::{Command, Stdio},
    sync::mpsc::{self, Receiver, SyncSender},
    thread,
    time::{Duration, Instant},
};

pub struct Worker<T, R> {
    tx: SyncSender<T>,
    rx: Receiver<R>,
    busy: bool,
}

impl<T: Send + 'static, R: Send + 'static> Worker<T, R> {
    pub fn new(name: &str, mut run: impl FnMut(T) -> R + Send + 'static) -> Self {
        let (tx, input) = mpsc::sync_channel(1);
        let (output, rx) = mpsc::sync_channel(1);
        thread::Builder::new()
            .name(name.into())
            .spawn(move || {
                unsafe {
                    libc::setpriority(libc::PRIO_DARWIN_THREAD, 0, libc::PRIO_DARWIN_BG);
                }
                for task in input {
                    if output.send(run(task)).is_err() {
                        break;
                    }
                }
            })
            .expect("start collector");
        Self {
            tx,
            rx,
            busy: false,
        }
    }
    pub fn submit(&mut self, t: T) -> bool {
        if self.busy || self.tx.try_send(t).is_err() {
            return false;
        }
        self.busy = true;
        true
    }
    pub fn take(&mut self) -> Option<R> {
        let value = self.rx.try_recv().ok()?;
        self.busy = false;
        Some(value)
    }
    pub fn ready(&self) -> bool {
        !self.busy
    }
}

pub fn output(cmd: &mut Command, timeout: u64) -> Result<String> {
    let mut child = cmd
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()?;
    let pipe = child.stdout.take().unwrap();
    let reader = thread::spawn(move || {
        let mut buf = Vec::new();
        pipe.take(16 * 1024 * 1024)
            .read_to_end(&mut buf)
            .map(|_| buf)
    });
    let start = Instant::now();
    let status = loop {
        if let Some(status) = child.try_wait()? {
            break status;
        }
        if start.elapsed() > Duration::from_secs(timeout) {
            let _ = child.kill();
            let _ = child.wait();
            anyhow::bail!("Helper timed out")
        }
        thread::sleep(Duration::from_millis(12));
    };
    let bytes = reader.join().unwrap()?;
    ensure!(status.success(), "Control request failed");
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}
