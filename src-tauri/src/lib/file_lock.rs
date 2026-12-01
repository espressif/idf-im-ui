//! Cross-process file locking and atomic file replacement, built on the standard library.

use anyhow::{anyhow, Context, Result};
use std::fs::{self, File, OpenOptions, TryLockError};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::thread;
use std::time::{Duration, Instant};
use uuid::Uuid;

const RETRY_INTERVAL: Duration = Duration::from_millis(10);
const WINDOWS_RENAME_RETRIES: u32 = 10;

/// Exclusive lock on the sibling file `.<name>.lock` of a target file.
///
/// The operating system releases the lock when this value is dropped or the process exits,
/// so a crashed process never leaves a stale lock behind. The lock file itself stays on disk.
/// The lock is advisory: it only excludes other code that takes the same lock.
#[derive(Debug)]
pub struct FileLock {
    _file: File,
}

impl FileLock {
    /// Locks `target`, waiting up to `timeout` for another holder to release it.
    pub fn acquire(target: &Path, timeout: Duration) -> Result<Self> {
        let lock_path = sibling_path(target, "lock");
        let file = OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(&lock_path)
            .with_context(|| anyhow!("opening lock file {}", lock_path.display()))?;
        let deadline = Instant::now() + timeout;
        loop {
            match file.try_lock() {
                Ok(()) => return Ok(Self { _file: file }),
                Err(TryLockError::WouldBlock) if Instant::now() < deadline => {
                    thread::sleep(RETRY_INTERVAL)
                }
                Err(TryLockError::WouldBlock) => {
                    return Err(anyhow!(
                        "Timed out waiting for lock {}",
                        lock_path.display()
                    ))
                }
                Err(TryLockError::Error(e)) => {
                    return Err(e).with_context(|| anyhow!("locking {}", lock_path.display()))
                }
            }
        }
    }
}

/// Replaces `path` with `contents` so readers see either the old or the new file, never a mix.
pub fn write_atomic(path: &Path, contents: &[u8]) -> Result<()> {
    let temp_path = sibling_path(path, &format!("{}.tmp", Uuid::new_v4()));
    let result = write_and_rename(&temp_path, path, contents);
    if result.is_err() {
        let _ = fs::remove_file(&temp_path);
    }
    result.with_context(|| anyhow!("writing to file {} failed", path.display()))
}

fn write_and_rename(temp_path: &Path, path: &Path, contents: &[u8]) -> io::Result<()> {
    let mut file = File::create_new(temp_path)?;
    file.write_all(contents)?;
    file.sync_all()?;
    drop(file);
    // Windows refuses the rename while another process has the target open, so retry briefly.
    let mut attempt = 0;
    loop {
        match fs::rename(temp_path, path) {
            Err(e)
                if cfg!(windows)
                    && e.kind() == io::ErrorKind::PermissionDenied
                    && attempt < WINDOWS_RENAME_RETRIES =>
            {
                attempt += 1;
                thread::sleep(RETRY_INTERVAL);
            }
            result => return result,
        }
    }
}

/// Returns the parent directory of `path`, using `.` for a bare file name.
pub fn parent_dir(path: &Path) -> &Path {
    match path.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent,
        _ => Path::new("."),
    }
}

fn sibling_path(path: &Path, suffix: &str) -> PathBuf {
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy())
        .unwrap_or_default();
    parent_dir(path).join(format!(".{name}.{suffix}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn test_lock_times_out_while_held_and_succeeds_after_release() -> Result<()> {
        let dir = tempdir()?;
        let target = dir.path().join("config.json");

        let held = FileLock::acquire(&target, Duration::from_millis(50))?;
        assert!(FileLock::acquire(&target, Duration::from_millis(30)).is_err());
        drop(held);
        FileLock::acquire(&target, Duration::from_millis(30))?;
        Ok(())
    }

    #[test]
    fn test_write_atomic_replaces_contents_and_leaves_no_temp_files() -> Result<()> {
        let dir = tempdir()?;
        let target = dir.path().join("config.json");

        write_atomic(&target, b"first")?;
        write_atomic(&target, b"second")?;
        assert_eq!(fs::read_to_string(&target)?, "second");
        assert_eq!(fs::read_dir(dir.path())?.count(), 1);
        Ok(())
    }
}
