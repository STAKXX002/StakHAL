use crate::exec::types::ExecError;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};

/// Default exclusive lock file preventing concurrent flashing sessions.
pub const DEFAULT_FLASH_LOCK_PATH: &str = "/run/lock/stakhal-flash.lock";

/// Exclusive advisory lock file guard (`flock` on Unix). Released automatically on drop.
#[derive(Debug)]
pub struct FlashLock {
    _file: File,
    path: PathBuf,
}

impl FlashLock {
    /// Acquire an exclusive non-blocking lock on `path`.
    /// Returns [`ExecError::LockHeld`] if another process already holds the lock.
    pub fn acquire(path: &Path) -> Result<Self, ExecError> {
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() && !parent.exists() {
                fs::create_dir_all(parent).map_err(|e| {
                    ExecError::Io(format!(
                        "failed to create lock directory '{}': {e}",
                        parent.display()
                    ))
                })?;
            }
        }

        let mut file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(path)
            .map_err(|e| {
                ExecError::Io(format!(
                    "failed to open lock file '{}': {e}",
                    path.display()
                ))
            })?;

        #[cfg(unix)]
        {
            use std::os::unix::io::AsRawFd;
            // SAFETY: `file` is a valid open file descriptor owned by this function.
            let rc = unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) };
            if rc != 0 {
                let err = io::Error::last_os_error();
                if err.kind() == io::ErrorKind::WouldBlock {
                    let holder = fs::read_to_string(path).unwrap_or_default();
                    let detail = holder.trim();
                    let message = if detail.is_empty() {
                        "another StakHAL flash process holds the lock".to_string()
                    } else {
                        format!("held by PID {detail}")
                    };
                    return Err(ExecError::LockHeld {
                        path: path.to_path_buf(),
                        message,
                    });
                }
                return Err(ExecError::Io(format!(
                    "flock failed on '{}': {err}",
                    path.display()
                )));
            }
        }

        let _ = file.set_len(0);
        let _ = writeln!(file, "{}", std::process::id());
        let _ = file.flush();

        Ok(Self {
            _file: file,
            path: path.to_path_buf(),
        })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }
}

#[cfg(unix)]
impl Drop for FlashLock {
    fn drop(&mut self) {
        use std::os::unix::io::AsRawFd;
        // Unlock explicitly before closing the fd so a concurrent fork/exec window
        // cannot temporarily keep the advisory lock alive on a pre-exec duplicate.
        unsafe {
            libc::flock(self._file.as_raw_fd(), libc::LOCK_UN);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lock_prevents_concurrent_acquisition_and_releases_on_drop() {
        let dir = tempfile::tempdir().unwrap();
        let lock_path = dir.path().join("stakhal-flash.lock");

        let lock1 = FlashLock::acquire(&lock_path).expect("first lock acquire must succeed");
        let err = FlashLock::acquire(&lock_path).expect_err("second lock acquire must fail");
        assert!(matches!(err, ExecError::LockHeld { .. }));

        drop(lock1);
        let _lock2 = FlashLock::acquire(&lock_path).expect("lock acquire after drop must succeed");
    }
}
