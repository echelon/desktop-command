use crate::worker::output;
use anyhow::{ensure, Context, Result};
use command_core::Op;
use std::{
    collections::HashMap,
    fs,
    os::unix::fs::{FileTypeExt, MetadataExt},
    path::{Path, PathBuf},
    process::Command,
};

#[derive(Debug, Clone)]
pub struct Pane {
    socket: PathBuf,
    server: String,
    session: String,
    window: String,
    pane: String,
    pid: String,
    pub name: String,
    pub title: String,
    pub command: String,
    pub cwd: String,
    pub active: bool,
    pub showing: bool,
    pub clients: Vec<String>,
    pub activity: u64,
}

fn command(socket: &Path) -> Command {
    let exe = ["/opt/homebrew/bin/tmux", "/usr/local/bin/tmux"]
        .into_iter()
        .find(|path| Path::new(path).is_file())
        .unwrap_or("tmux");
    let mut cmd = Command::new(exe);
    cmd.env_remove("TMUX").args(["-N", "-S"]).arg(socket);
    cmd
}

impl Pane {
    pub fn id(&self) -> String {
        format!("p:{}:{}:{}", self.server, self.pane, self.pid)
    }
    pub fn label(&self) -> String {
        format!("tmux {}", self.pane)
    }

    pub fn act(&self, op: Op, tty: Option<&str>) -> Result<()> {
        let mut cmd = command(&self.socket);
        let identity = output(
            cmd.args([
                "display-message",
                "-p",
                "-t",
                &self.pane,
                "#{pid} #{pane_pid} #{window_id}",
            ]),
            2,
        )?;
        ensure!(
            identity.trim() == format!("{} {} {}", self.server, self.pid, self.window),
            "Pane replaced"
        );
        let mut cmd = command(&self.socket);
        match op {
            Op::ForceQuit => anyhow::bail!("Only applications can be force quit"),
            Op::Close => {
                cmd.args(["kill-pane", "-t", &self.pane]);
            }
            Op::Focus => {
                let tty = tty.context("No attached terminal")?;
                let live = output(
                    command(&self.socket).args([
                        "list-clients",
                        "-F",
                        "#{session_id}\t#{client_tty}",
                    ]),
                    2,
                )?;
                ensure!(
                    live.lines()
                        .any(|line| line.split_once('\t') == Some((self.session.as_str(), tty))),
                    "Terminal client changed. Refresh and retry"
                );
                let target = format!("{}:{}", self.session, self.window);
                cmd.args([
                    "select-window",
                    "-t",
                    &target,
                    ";",
                    "select-pane",
                    "-t",
                    &self.pane,
                ]);
            }
        }
        output(&mut cmd, 2)?;
        if op == Op::Focus {
            let active = output(
                command(&self.socket).args([
                    "display-message",
                    "-p",
                    "-t",
                    &format!("{}:", self.session),
                    "#{pane_id}",
                ]),
                2,
            )?;
            ensure!(
                active.trim() == self.pane,
                "tmux did not select the requested pane"
            );
        }
        Ok(())
    }
}

fn parse(socket: &Path, raw: &str) -> Vec<Pane> {
    let mut clients: HashMap<&str, Vec<String>> = HashMap::new();
    let mut result = vec![];
    for line in raw.lines() {
        let fields: Vec<_> = line.split('\t').collect();
        if let ["C", session, tty] = fields.as_slice() {
            clients.entry(session).or_default().push(tty.to_string());
        }
    }
    for line in raw.lines() {
        let fields: Vec<_> = line.split('\t').collect();
        let ["P", server, session, window, pane, pid, wa, pa, activity, command, cwd, sname, index, wname, ptitle] =
            fields.as_slice()
        else {
            continue;
        };
        if ![server, pid].iter().all(|x| x.parse::<u32>().is_ok())
            || ![(session, '$'), (window, '@'), (pane, '%')]
                .iter()
                .all(|(s, prefix)| {
                    s.strip_prefix(*prefix)
                        .is_some_and(|v| v.parse::<u32>().is_ok())
                })
        {
            continue;
        }
        let name = format!("{sname} / {index} · {wname}");
        result.push(Pane {
            socket: socket.into(),
            server: server.to_string(),
            session: session.to_string(),
            window: window.to_string(),
            pane: pane.to_string(),
            pid: pid.to_string(),
            name,
            title: ptitle.to_string(),
            command: command.to_string(),
            cwd: cwd.to_string(),
            active: *pa == "1" && *wa == "1",
            showing: *wa == "1",
            clients: clients.get(*session).cloned().unwrap_or_default(),
            activity: activity.parse().unwrap_or(0),
        });
    }
    // A linked window can belong to multiple sessions. Prefer an attached one.
    result.sort_by_key(|p| (p.id(), p.clients.is_empty(), !p.showing));
    result.dedup_by_key(|p| p.id());
    result
}

fn collect(socket: &Path) -> Result<Vec<Pane>> {
    let pane_format="P\t#{pid}\t#{session_id}\t#{window_id}\t#{pane_id}\t#{pane_pid}\t#{window_active}\t#{pane_active}\t#{window_activity}\t#{pane_current_command}\t#{pane_current_path}\t#{session_name}\t#{window_index}\t#{window_name}\t#{pane_title}";
    let data = output(
        command(socket).args([
            "list-panes",
            "-a",
            "-F",
            pane_format,
            ";",
            "list-clients",
            "-F",
            "C\t#{session_id}\t#{client_tty}",
        ]),
        2,
    )?;
    Ok(parse(socket, &data))
}

pub fn scan(_: ()) -> Result<Vec<Pane>> {
    let uid = unsafe { libc::geteuid() };
    let dir = PathBuf::from(std::env::var_os("TMUX_TMPDIR").unwrap_or_else(|| "/tmp".into()))
        .join(format!("tmux-{uid}"));
    let mut sockets = vec![];
    if let Ok(entries) = fs::read_dir(dir) {
        sockets.extend(entries.flatten().map(|f| f.path()));
    }
    if let Some(extra) = std::env::var_os("DESKTOP_COMMAND_TMUX_SOCKETS") {
        sockets.extend(std::env::split_paths(&extra));
    }
    sockets.sort();
    sockets.dedup();
    let mut panes = vec![];
    let mut failed = false;
    for socket in sockets {
        if !socket
            .symlink_metadata()
            .is_ok_and(|m| m.uid() == uid && m.file_type().is_socket())
        {
            continue;
        }
        match collect(&socket) {
            Ok(found) => panes.extend(found),
            Err(_) => failed = true,
        }
    }
    if panes.is_empty() && failed {
        return None.context("tmux unavailable");
    }
    Ok(panes)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn links_only_the_exact_client() {
        let panes=parse(Path::new("fake"),"P\t432\t$1\t@5\t%3\t4321\t1\t1\t8\tvim\t/tmp\tdev\t0\tedit\tfile\nC\t$2\t/dev/ttys123\nC\t$1\t/dev/ttys456\n");
        assert_eq!(panes.len(), 1);
        assert_eq!(panes[0].clients, ["/dev/ttys456"]);
        assert!(panes[0].active);
    }
}
