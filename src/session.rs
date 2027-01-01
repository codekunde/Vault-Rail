//! One small file, `session.lock`, that answers two questions at startup.
//!
//! Is Vault Rail already running? Then the file is locked. Did the last run crash? Then the file
//! is still there but unlocked: Windows drops a lock when its process ends, and a normal exit
//! deletes the file. The file lists the attached vault windows and how they looked before, so the
//! next start can give them back after a crash.

use std::fs::{self, File, TryLockError};
use std::io::{self, Read, Seek, Write};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::platform::{Original, WindowId};

pub struct Session {
    path: PathBuf,
    /// Holds the lock for as long as the session lives.
    file: File,
    /// The windows that a crashed run left attached. Empty after a normal exit.
    pub left_behind: Vec<(WindowId, Original)>,
}

/// The file's contents.
#[derive(Default, Serialize, Deserialize)]
struct Contents {
    attached: Vec<(WindowId, Original)>,
}

/// Starts the session, or gives `None` if another copy is running.
pub fn start(folder: &Path) -> io::Result<Option<Session>> {
    let path = folder.join("session.lock");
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
    // A new file is empty. One that can't be read has nothing to give back either.
    let contents: Contents = toml::from_slice(&text).unwrap_or_default();
    Ok(Some(Session {
        path,
        file,
        left_behind: contents.attached,
    }))
}

impl Session {
    /// Notes the attached windows for the next start, in case this run crashes.
    pub fn record(&mut self, attached: &[(WindowId, Original)]) -> anyhow::Result<()> {
        let text = toml::to_string(&Contents {
            attached: attached.to_vec(),
        })?;
        self.file.rewind()?;
        self.file.write_all(text.as_bytes())?;
        self.file.set_len(text.len() as u64)?;
        Ok(())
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
    use crate::platform::{Original, WindowId};

    #[test]
    fn tells_a_second_copy_a_crash_and_a_normal_exit_apart() {
        let folder =
            std::env::temp_dir().join(format!("vault-rail-test-{}-session", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let window = |id, maximised| {
            let original = Original {
                style: 0x16CF_0000,
                maximised,
                place: [-1920, 360, 100, 900],
                backdrop: None, // as on Windows 10
                corners: maximised.then_some(2),
            };
            (WindowId(id), original)
        };

        let mut first = start(&folder).unwrap().unwrap();
        assert_eq!(first.left_behind, []);
        first
            .record(&[window(123456, false), window(789, true)])
            .unwrap();
        first.record(&[window(789, true)]).unwrap(); // shorter than what was there
        assert!(start(&folder).unwrap().is_none(), "a second copy started");

        drop(first); // like a crash: the lock goes, the file stays
        let second = start(&folder).unwrap().unwrap();
        assert_eq!(second.left_behind, [window(789, true)]);

        second.end();
        drop(second);
        let third = start(&folder).unwrap().unwrap();
        assert_eq!(third.left_behind, []);

        third.end();
        drop(third);

        // The first version wrote only a number.
        std::fs::write(folder.join("session.lock"), "123456").unwrap();
        let fourth = start(&folder).unwrap().unwrap();
        assert_eq!(fourth.left_behind, []);
        fourth.end();
        drop(fourth);
        std::fs::remove_dir_all(folder).unwrap();
    }
}
