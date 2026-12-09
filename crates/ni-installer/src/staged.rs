//! Putting new files in place without ever leaving a half-installed app, for
//! [`crate::install`], and deleting a file that may still be in use, shared with
//! [`crate::uninstall`].
//!
//! Each new file is written beside the old one first (`<name>.ni-new`). Only when every one is
//! there, with its SHA-256 checked, are the old ones swapped out (kept as `<name>.ni-old` until
//! all are in), so a damaged download, a full disk or a locked file leaves the installed version
//! as it was. An old file that can't be deleted once swapped out (an exe still running) is
//! renamed to a unique name and goes at the next restart.

use std::path::{Path, PathBuf};

use anyhow::Context;

use crate::output::Output;
use crate::platform::Platform;

const NEW: &str = ".ni-new";
const OLD: &str = ".ni-old";

/// The files being put in place.
#[derive(Default)]
pub struct Staged {
    targets: Vec<PathBuf>,
    swapped: Vec<(PathBuf, bool)>,
}

impl Staged {
    /// `target` will be replaced; returns where to write its new bytes.
    pub fn add(&mut self, target: &Path) -> PathBuf {
        if !self.targets.iter().any(|t| t == target) {
            self.targets.push(target.to_path_buf());
        }
        with_suffix(target, NEW)
    }

    /// Before anything was swapped: delete what was written.
    pub fn discard(&self) {
        for target in &self.targets {
            let _ = std::fs::remove_file(with_suffix(target, NEW));
        }
    }

    /// Put every new file in place. On a failure, the files already swapped go back to the old
    /// ones and the new ones are deleted.
    pub fn swap(&mut self) -> anyhow::Result<()> {
        for target in self.targets.clone() {
            let old = with_suffix(&target, OLD);
            let had_old = target.exists();
            let result = (|| -> anyhow::Result<()> {
                if had_old {
                    let _ = std::fs::remove_file(&old);
                    // A running exe can be renamed, though not replaced.
                    std::fs::rename(&target, &old)
                        .with_context(|| format!("{} is in use", target.display()))?;
                }
                std::fs::rename(with_suffix(&target, NEW), &target)
                    .with_context(|| format!("putting {} in place", target.display()))
            })();
            if let Err(err) = result {
                if had_old && !target.exists() {
                    let _ = std::fs::rename(&old, &target);
                }
                self.roll_back();
                return Err(err);
            }
            self.swapped.push((target, had_old));
        }
        Ok(())
    }

    fn roll_back(&mut self) {
        for (target, had_old) in self.swapped.drain(..).rev() {
            let _ = std::fs::remove_file(&target);
            if had_old {
                let _ = std::fs::rename(with_suffix(&target, OLD), &target);
            }
        }
        self.discard();
    }

    /// Delete the old versions; one still in use goes at the next restart.
    pub fn clean_up(&self, platform: &mut dyn Platform, out: &mut Output) {
        for (target, had_old) in &self.swapped {
            if *had_old {
                let _ = remove_file(&with_suffix(target, OLD), platform, out);
            }
        }
    }
}

fn with_suffix(path: &Path, suffix: &str) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(suffix);
    PathBuf::from(name)
}

/// What became of a file to delete.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Removed {
    Now,
    AtRestart,
    No,
}

/// Delete a file now, or at the next restart if it stays in use. An exe whose process was just
/// stopped is still locked for a moment after it exits, so a refused delete is tried again for a
/// few seconds first.
pub fn remove_file(path: &Path, platform: &mut dyn Platform, out: &mut Output) -> Removed {
    let mut tries = 0;
    let err = loop {
        match std::fs::remove_file(path) {
            Ok(()) => return Removed::Now,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Removed::Now,
            Err(err) if tries < 15 && err.kind() == std::io::ErrorKind::PermissionDenied => {
                tries += 1;
                std::thread::sleep(std::time::Duration::from_millis(200));
            }
            Err(err) => break err,
        }
    };
    // Renamed aside first, so the restart deletes this file and not one a reinstall puts at
    // `path` before then. A file that can't be renamed is scheduled under its own name.
    let doomed = set_aside(path).unwrap_or_else(|| path.to_path_buf());
    match platform.at_restart(&doomed, None) {
        Ok(()) => {
            out.info(format!(
                "{} is in use ({err}); it goes at the next restart",
                path.display()
            ));
            Removed::AtRestart
        }
        Err(later) => {
            out.info(format!(
                "could not delete {}: {err}; {later:#}",
                path.display()
            ));
            Removed::No
        }
    }
}

/// Rename `path` to a unique name beside it (a running exe can be renamed, though not deleted);
/// the new name, `None` when it could not be renamed.
fn set_aside(path: &Path) -> Option<PathBuf> {
    let aside = with_suffix(path, &format!(".ni-del-{}", uuid::Uuid::new_v4().simple()));
    std::fs::rename(path, &aside).ok().map(|()| aside)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_file_set_aside_frees_its_name() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("sample-app.exe");
        std::fs::write(&file, "old").unwrap();
        let aside = set_aside(&file).unwrap();
        assert!(!file.exists());
        assert_eq!(std::fs::read_to_string(&aside).unwrap(), "old");
        let name = aside.file_name().unwrap().to_string_lossy().into_owned();
        assert!(name.starts_with("sample-app.exe.ni-del-"), "{name}");
        // A reinstall's file at the old name is a different file from the one set aside.
        std::fs::write(&file, "new").unwrap();
        assert_ne!(set_aside(&file).unwrap(), aside);
        assert_eq!(set_aside(&dir.path().join("missing")), None);
    }

    #[test]
    fn a_failed_swap_puts_the_old_files_back() {
        let dir = tempfile::tempdir().unwrap();
        let (a, b) = (dir.path().join("a.exe"), dir.path().join("b.exe"));
        std::fs::write(&a, "a v1").unwrap();
        std::fs::write(&b, "b v1").unwrap();
        let mut staged = Staged::default();
        std::fs::write(staged.add(&a), "a v2").unwrap();
        // b's new file is never written, so its swap fails after a's succeeded.
        staged.add(&b);
        assert!(staged.swap().is_err());
        assert_eq!(std::fs::read_to_string(&a).unwrap(), "a v1");
        assert_eq!(std::fs::read_to_string(&b).unwrap(), "b v1");
        let names: Vec<_> = std::fs::read_dir(dir.path())
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        assert!(names.iter().all(|n| !n.contains(".ni-")), "{names:?}");
    }
}
