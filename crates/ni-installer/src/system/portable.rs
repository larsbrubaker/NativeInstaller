//! Stand-ins for the Windows calls in `windows.rs`, so the installer builds and its logic is
//! tested off Windows. Nothing here installs anything: the products are Windows programs.

use std::fs::File;
use std::path::{Path, PathBuf};
use std::time::Duration;

use super::{Folder, InstalledEntry, Shortcut, UninstallEntry};
use crate::extras::FileType;

fn windows_only<T>(what: &str) -> anyhow::Result<T> {
    anyhow::bail!("{what} needs Windows")
}

pub fn is_elevated() -> bool {
    true
}

pub fn interactive_user() -> Option<String> {
    None
}

pub fn harden_dll_search() {}

pub fn is_running(_image: &str) -> bool {
    false
}

pub fn stored_account(_key: &str, _value: &str) -> anyhow::Result<Option<String>> {
    Ok(None)
}

pub fn store_account(_key: &str, _value: &str, _sid: &str) -> anyhow::Result<()> {
    windows_only("recording the app's account")
}

pub fn forget_account(_key: &str) -> anyhow::Result<()> {
    Ok(())
}

pub fn store_update_result(_key: &str, _json: &str) -> anyhow::Result<()> {
    windows_only("recording how the update went")
}

pub fn secure_install_dir(_dir: &Path) -> anyhow::Result<()> {
    windows_only("securing the install folder")
}

pub fn check_admin_only(_dir: &Path) -> anyhow::Result<()> {
    windows_only("checking the install folder's permissions")
}

/// What Windows' `open_staged` (`staged_file.rs`) checks, with what std offers, so the update
/// helper's tests run here: inside `data_dir` by plain names, no symbolic link on the way, a
/// file, and the path it resolves to is the one named.
pub fn open_staged(data_dir: &Path, staged: &Path) -> anyhow::Result<File> {
    let relative = super::staged_relative(data_dir, staged)?;
    let mut at = data_dir.to_path_buf();
    for part in relative.components() {
        at.push(part);
        if std::fs::symlink_metadata(&at)?.file_type().is_symlink() {
            anyhow::bail!("{} is a link", at.display());
        }
    }
    let file = File::open(staged)?;
    if !file.metadata()?.is_file() {
        anyhow::bail!("{} is not a file", staged.display());
    }
    if std::fs::canonicalize(staged)? != std::fs::canonicalize(data_dir)?.join(&relative) {
        anyhow::bail!("{} is not where it says", staged.display());
    }
    Ok(file)
}

pub fn secure_data_dir(_dir: &Path, _user: &str) -> anyhow::Result<String> {
    windows_only("securing the data folder")
}

pub fn secure_admin_only(_dir: &Path) -> anyhow::Result<()> {
    windows_only("securing a folder")
}

pub fn account_sid(_name: &str) -> anyhow::Result<String> {
    windows_only("looking up an account")
}

pub fn grant_users_modify(_dir: &Path) -> anyhow::Result<()> {
    windows_only("a folder's permissions")
}

pub fn run_limited(_exe: &Path, _args: &[&str], _limit: Duration) -> anyhow::Result<Option<i32>> {
    windows_only("a prerequisite's installer")
}

pub fn known_folder(_folder: Folder) -> anyhow::Result<PathBuf> {
    windows_only("the Start menu")
}

pub fn create_shortcut(_link: &Path, _shortcut: &Shortcut) -> anyhow::Result<()> {
    windows_only("a shortcut")
}

pub fn read_entry(_key: &str) -> Option<InstalledEntry> {
    None
}

pub fn write_entry(_key: &str, _entry: &UninstallEntry) -> anyhow::Result<()> {
    windows_only("the Apps & Features entry")
}

pub fn delete_entry(_key: &str) -> anyhow::Result<()> {
    Ok(())
}

pub fn at_restart(_from: &Path, _to: Option<&Path>) -> anyhow::Result<()> {
    windows_only("replacing a file at the next restart")
}

/// `path` (a file or empty folder in `dir`) deleted now, never through a link.
pub fn delete_inside(dir: &Path, path: &Path) -> std::io::Result<()> {
    let meta = std::fs::symlink_metadata(path)?;
    if meta.file_type().is_symlink() || !path.starts_with(dir) || path == dir {
        return Err(std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            format!(
                "{}: a link, or not inside {}",
                path.display(),
                dir.display()
            ),
        ));
    }
    if meta.is_dir() {
        std::fs::remove_dir(path)
    } else {
        std::fs::remove_file(path)
    }
}

pub fn wait_for_exit(_pid: u32, _limit: Duration) {}

/// There is no one to ask, so the answer is no.
pub fn ask(title: &str, text: &str) -> bool {
    eprintln!("{title}: {text}");
    false
}

pub fn message(title: &str, text: &str, _error: bool) {
    eprintln!("{title}: {text}");
}

pub fn register_file_types(_app: &Path, _types: &[FileType]) -> anyhow::Result<()> {
    windows_only("registering file types")
}

pub fn unregister_file_types(_types: &[FileType]) -> anyhow::Result<()> {
    Ok(())
}

pub fn register_thumbnail_handler(
    _dir: &Path,
    _handler: &crate::thumbnail::ThumbnailHandler,
) -> anyhow::Result<()> {
    windows_only("registering the thumbnail handler")
}

pub fn unregister_thumbnail_handler(
    _handler: &crate::thumbnail::ThumbnailHandler,
) -> anyhow::Result<()> {
    Ok(())
}

pub fn associations_changed() {}

pub fn delete_previous_entry(_key: &str) -> anyhow::Result<bool> {
    Ok(false)
}

pub fn launch_unelevated(_exe: &Path, _arguments: &str, _dir: &Path) -> anyhow::Result<()> {
    windows_only("starting the app")
}
