use anyhow::{ensure, Result};
use command_core::{root, validate_root, Snapshot};
use std::{
    collections::HashSet,
    fs::{self, DirBuilder, File, OpenOptions},
    os::unix::fs::{DirBuilderExt, OpenOptionsExt},
    path::Path,
    sync::atomic::{AtomicU64, Ordering},
};

pub fn prepare() -> Result<File> {
    unsafe {
        libc::umask(0o077);
    }
    let dir = root();
    if !dir.exists() {
        DirBuilder::new().mode(0o700).create(&dir)?;
    }
    validate_root()?;
    let lock = OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .custom_flags(libc::O_NOFOLLOW)
        .open(dir.join("lock"))?;
    lock.try_lock()
        .map_err(|_| anyhow::anyhow!("Desktop Command is already running"))?;
    let previews = dir.join("previews");
    if !previews.exists() {
        fs::create_dir(&previews)?
    }
    ensure!(
        previews.symlink_metadata()?.is_dir(),
        "Invalid preview directory"
    );
    Ok(lock)
}

fn atomic(path: &Path, bytes: &[u8]) -> Result<()> {
    let staging = path.with_extension("part");
    fs::write(&staging, bytes)?;
    fs::rename(&staging, path)?;
    Ok(())
}

pub fn preview(bytes: &[u8]) -> Result<String> {
    static SEQ: AtomicU64 = AtomicU64::new(0);
    let file = format!(
        "{}-{}.jpg",
        command_core::now(),
        SEQ.fetch_add(1, Ordering::Relaxed)
    );
    atomic(&root().join("previews").join(&file), bytes)?;
    Ok(file)
}

pub fn save(snapshot: &Snapshot) -> Result<()> {
    atomic(&root().join("state.json"), &serde_json::to_vec(snapshot)?)
}

pub fn load() -> Snapshot {
    let mut snapshot: Snapshot = fs::read(root().join("state.json"))
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default();
    for i in &mut snapshot.items {
        if i.preview
            .as_ref()
            .is_some_and(|p| !root().join("previews").join(p).is_file())
        {
            i.preview = None
        }
    }
    snapshot
}

// Sweep orphaned and oldest images on a slow cadence. Keep the on-disk
// cache independent of the number of live browser tabs.
pub fn prune(snapshot: &mut Snapshot) -> Result<()> {
    let mut keep: HashSet<String> = snapshot
        .items
        .iter()
        .filter_map(|i| i.preview.clone())
        .collect();
    let mut files = fs::read_dir(root().join("previews"))?
        .flatten()
        .collect::<Vec<_>>();
    files.sort_by_key(|e| std::cmp::Reverse(e.file_name()));
    let mut size = 0;
    for file in files {
        let name = file.file_name().to_string_lossy().into_owned();
        if !name.ends_with(".jpg") && !name.ends_with(".part") {
            continue;
        }
        if keep.contains(&name) && size < 96 * 1024 * 1024 {
            size += file.metadata()?.len();
        } else {
            fs::remove_file(file.path())?;
            keep.remove(&name);
        }
    }
    for i in &mut snapshot.items {
        if i.preview.as_ref().is_some_and(|p| !keep.contains(p)) {
            i.preview = None
        }
    }
    Ok(())
}
