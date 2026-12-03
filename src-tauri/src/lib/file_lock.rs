//! Cross-process file locking and atomic file replacement, built on the standard library.

use anyhow::{anyhow, Context, Result};
use log::warn;
use std::fs::{self, File, OpenOptions, TryLockError};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::thread;
use std::time::{Duration, Instant};
use uuid::Uuid;

const RETRY_INTERVAL: Duration = Duration::from_millis(10);
/// The wait doubles after each failed rename: 10 ms up to 640 ms, about 1.3 s in total.
const WINDOWS_RENAME_RETRIES: u32 = 7;
const WINDOWS_ERROR_ACCESS_DENIED: i32 = 5;
const WINDOWS_ERROR_SHARING_VIOLATION: i32 = 32;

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
            .with_context(|| format!("opening lock file {}", lock_path.display()))?;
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
                    return Err(e).with_context(|| format!("locking {}", lock_path.display()))
                }
            }
        }
    }
}

/// Replaces `path` with `contents` so readers see either the old or the new file, never a mix.
///
/// On Windows another program (an IDE, an antivirus scanner) can hold `path` open and block
/// the rename. The rename is retried for about 1.3 s; if it still fails, `path` is written in
/// place instead, which is not atomic but never fails where a plain write would succeed.
pub fn write_atomic(path: &Path, contents: &[u8]) -> Result<()> {
    let temp_path = sibling_path(path, &format!("{}.tmp", Uuid::new_v4()));
    let result = write_new_file(&temp_path, contents)
        .and_then(|()| replace_with_temp(&temp_path, path, contents));
    if temp_path.exists() {
        let _ = fs::remove_file(&temp_path);
    }
    result.with_context(|| format!("writing to file {} failed", path.display()))
}

fn write_new_file(path: &Path, contents: &[u8]) -> io::Result<()> {
    let mut file = File::create_new(path)?;
    file.write_all(contents)?;
    file.sync_all()
}

fn replace_with_temp(temp_path: &Path, path: &Path, contents: &[u8]) -> io::Result<()> {
    let mut wait = RETRY_INTERVAL;
    let mut retries_left = WINDOWS_RENAME_RETRIES;
    loop {
        match fs::rename(temp_path, path) {
            Err(e) if is_windows_sharing_error(&e) && retries_left > 0 => {
                thread::sleep(wait);
                wait *= 2;
                retries_left -= 1;
            }
            Err(e) if is_windows_sharing_error(&e) => {
                warn!(
                    "Could not replace {} atomically ({e}); writing it in place",
                    path.display()
                );
                return write_in_place(path, contents);
            }
            result => return result,
        }
    }
}

fn is_windows_sharing_error(error: &io::Error) -> bool {
    cfg!(windows)
        && matches!(
            error.raw_os_error(),
            Some(WINDOWS_ERROR_ACCESS_DENIED | WINDOWS_ERROR_SHARING_VIOLATION)
        )
}

fn write_in_place(path: &Path, contents: &[u8]) -> io::Result<()> {
    let mut file = OpenOptions::new().write(true).truncate(true).open(path)?;
    file.write_all(contents)?;
    file.sync_all()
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

#[cfg(all(test, windows))]
mod windows_tests {
    use super::*;
    use std::os::windows::fs::OpenOptionsExt;
    use tempfile::tempdir;

    const FILE_SHARE_READ: u32 = 0x1;
    const FILE_SHARE_WRITE: u32 = 0x2;

    /// Opens `path` the way another program might: without delete sharing, which blocks a rename.
    fn hold_open(path: &Path, share_mode: u32) -> io::Result<File> {
        OpenOptions::new()
            .read(true)
            .share_mode(share_mode)
            .open(path)
    }

    fn temp_file_count(dir: &Path) -> io::Result<usize> {
        Ok(fs::read_dir(dir)?
            .filter_map(|entry| entry.ok())
            .filter(|entry| entry.file_name().to_string_lossy().ends_with(".tmp"))
            .count())
    }

    #[test]
    fn test_write_atomic_retries_while_target_is_briefly_held() -> Result<()> {
        let dir = tempdir()?;
        let target = dir.path().join("config.json");
        fs::write(&target, "old")?;

        // Read-only sharing also blocks the in-place fallback, so success means a retried rename.
        let held = hold_open(&target, FILE_SHARE_READ)?;
        let releaser = thread::spawn(move || {
            thread::sleep(Duration::from_millis(200));
            drop(held);
        });
        let result = write_atomic(&target, b"new");
        releaser
            .join()
            .map_err(|_| anyhow!("releaser thread panicked"))?;

        result?;
        assert_eq!(fs::read_to_string(&target)?, "new");
        assert_eq!(temp_file_count(dir.path())?, 0);
        Ok(())
    }

    #[test]
    fn test_write_atomic_falls_back_to_in_place_write_while_target_stays_held() -> Result<()> {
        let dir = tempdir()?;
        let target = dir.path().join("config.json");
        fs::write(&target, "old")?;

        let _held = hold_open(&target, FILE_SHARE_READ | FILE_SHARE_WRITE)?;
        write_atomic(&target, b"new")?;

        assert_eq!(fs::read_to_string(&target)?, "new");
        assert_eq!(temp_file_count(dir.path())?, 0);
        Ok(())
    }

    #[test]
    fn test_write_atomic_fails_and_keeps_old_contents_while_target_is_held_exclusively(
    ) -> Result<()> {
        let dir = tempdir()?;
        let target = dir.path().join("config.json");
        fs::write(&target, "old")?;

        let held = hold_open(&target, 0)?;
        let result = write_atomic(&target, b"new");
        drop(held);

        assert!(result.is_err());
        assert_eq!(fs::read_to_string(&target)?, "old");
        assert_eq!(temp_file_count(dir.path())?, 0);
        Ok(())
    }
}
