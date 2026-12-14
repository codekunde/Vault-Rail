//! One small file, `session.lock`, that answers two questions at startup.
//!
//! Is a rail already running? Then the file is locked. Did the last run crash? Then the file is
//! still there but unlocked: Windows drops a lock when its process ends, and a normal exit deletes
//! the file. The file holds the id of the rail's window, so a crashed rail's strip can be removed.

use std::fs::{self, File, TryLockError};
use std::io::{self, Read, Seek, Write};
use std::path::{Path, PathBuf};

use crate::platform::WindowId;

pub struct Session {
    path: PathBuf,
    /// Holds the lock for as long as the session lives.
    file: File,
    pub after_crash: bool,
    /// The window of the rail that crashed, if it got as far as opening one.
    pub crashed_rail: Option<WindowId>,
}

/// Starts the session, or gives `None` if another rail is running.
pub fn start(folder: &Path) -> io::Result<Option<Session>> {
    let path = folder.join("session.lock");
    let after_crash = path.exists();
    let mut file = File::options()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(&path)?;
    match file.try_lock() {
        Ok(()) => {}
        Err(TryLockError::WouldBlock) => return Ok(None),
        Err(TryLockError::Error(error)) => return Err(error),
    }

    let mut text = Vec::new();
    file.read_to_end(&mut text)?;
    let crashed_rail = String::from_utf8_lossy(&text).trim().parse().ok();
    Ok(Some(Session {
        path,
        file,
        after_crash,
        crashed_rail: crashed_rail.map(WindowId),
    }))
}

impl Session {
    /// Notes the rail's window for the next start, in case this run crashes.
    pub fn record_rail(&mut self, rail: WindowId) -> io::Result<()> {
        self.file.set_len(0)?;
        self.file.rewind()?;
        write!(self.file, "{}", rail.0)
    }

    /// A normal exit. Without this call, the next start counts as "after a crash".
    pub fn end(&self) {
        if let Err(error) = fs::remove_file(&self.path) {
            tracing::warn!("cannot delete {}: {error}", self.path.display());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::start;
    use crate::platform::WindowId;

    #[test]
    fn tells_a_second_copy_a_crash_and_a_normal_exit_apart() {
        let folder =
            std::env::temp_dir().join(format!("vault-rail-test-{}-session", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();

        let mut first = start(&folder).unwrap().unwrap();
        assert!(!first.after_crash);
        assert_eq!(first.crashed_rail, None);
        first.record_rail(WindowId(123456)).unwrap();
        first.record_rail(WindowId(789)).unwrap();
        assert!(start(&folder).unwrap().is_none(), "a second copy started");

        drop(first); // like a crash: the lock goes, the file stays
        let second = start(&folder).unwrap().unwrap();
        assert!(second.after_crash);
        assert_eq!(second.crashed_rail, Some(WindowId(789)));

        second.end();
        drop(second);
        let third = start(&folder).unwrap().unwrap();
        assert!(!third.after_crash);

        third.end();
        drop(third);
        std::fs::remove_dir_all(folder).unwrap();
    }
}
