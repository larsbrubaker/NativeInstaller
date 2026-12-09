//! Taking over from the installer a product's engine install replaces (an Inno Setup one, say),
//! so only one copy of the app remains: what it left in the install dir
//! ([`crate::extras::Extras::obsolete_dirs`]; its files are `obsolete_files`), its shortcuts and
//! its Apps & Features entry. Its uninstaller is never run: it would remove files this install
//! just put in place.
//!
//! Every delete stays inside the folder it is relative to, and never goes through a link or
//! junction: one in the install dir could otherwise point Setup, elevated, at anything. In the
//! install dir, a user may be able to write (`writable_dirs`), so the paths checked are checked
//! again on the handle the delete goes through ([`crate::system::delete_inside`]), and a
//! leftover that can't be deleted now is left, never deleted at the next restart: that would
//! resolve its path once more, as SYSTEM, after any swap.

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use crate::install::in_dir;
use crate::output::Output;
use crate::platform::Platform;
use crate::spec::InstallerSpec;
use crate::staged::{remove_file, Removed};
use crate::system::delete_inside;

/// Empty the folders another installer left in `dir` of everything this install did not put
/// there (`installed`, the record's files), then remove them when empty.
pub(crate) fn remove_obsolete_dirs(
    spec: &InstallerSpec,
    dir: &Path,
    installed: &[String],
    out: &mut Output,
) {
    let keep: HashSet<String> = installed.iter().map(|f| f.to_lowercase()).collect();
    for sub in spec.extras.obsolete_dirs {
        let sub = sub.replace('\\', "/").trim_matches('/').to_owned();
        let Some(path) = in_dir(dir, &sub).filter(|path| is_real_dir_below(dir, path)) else {
            continue;
        };
        let removed = sweep(dir, &path, &sub, &keep, out);
        let _ = delete_inside(dir, &path);
        if removed > 0 {
            out.info(format!(
                "removed {removed} file(s) in {sub}, which an earlier installer left"
            ));
        }
    }
}

/// `path` (inside `dir`) and every folder between them are real folders, not links or
/// junctions.
fn is_real_dir_below(dir: &Path, path: &Path) -> bool {
    let Ok(below) = path.strip_prefix(dir) else {
        return false;
    };
    let mut at = dir.to_path_buf();
    below.components().all(|part| {
        at.push(part);
        std::fs::symlink_metadata(&at).is_ok_and(|meta| meta.is_dir() && !is_link(&meta))
    })
}

/// A symbolic link, a junction or any other reparse point: never followed.
fn is_link(meta: &std::fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
        if meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return true;
        }
    }
    meta.file_type().is_symlink()
}

/// Remove every file under `path` (at `rel` in the install dir `dir`) not in `keep`, and the
/// folders left empty; links are left as they are. How many files went.
fn sweep(dir: &Path, path: &Path, rel: &str, keep: &HashSet<String>, out: &mut Output) -> usize {
    let Ok(entries) = std::fs::read_dir(path) else {
        return 0;
    };
    let mut removed = 0;
    for entry in entries.flatten() {
        let (path, name) = (entry.path(), entry.file_name());
        let rel = format!("{rel}/{}", name.to_string_lossy());
        let Ok(meta) = std::fs::symlink_metadata(&path) else {
            continue;
        };
        if is_link(&meta) {
            out.info(format!("left {}: a link, not followed", path.display()));
        } else if meta.is_dir() {
            removed += sweep(dir, &path, &rel, keep, out);
            let _ = delete_inside(dir, &path);
        } else if !keep.contains(&rel.to_lowercase()) && remove_leftover(dir, &path, out) {
            removed += 1;
        }
    }
    removed
}

/// Delete another installer's leftover `path` in the install dir `dir` now: whether it went. One
/// that can't be is left and logged; it does no harm. An exe whose process was just stopped is
/// still locked for a moment after it exits, so an access refused is tried again for a few
/// seconds first.
pub(crate) fn remove_leftover(dir: &Path, path: &Path, out: &mut Output) -> bool {
    let mut tries = 0;
    loop {
        match delete_inside(dir, path) {
            Ok(()) => return true,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return false,
            // ERROR_ACCESS_DENIED; a refusal of delete_inside's own has no OS error code.
            Err(err) if tries < 15 && err.raw_os_error() == Some(5) => {
                tries += 1;
                std::thread::sleep(std::time::Duration::from_millis(200));
            }
            Err(err) => {
                out.info(format!(
                    "left {}: it could not be deleted ({err}); it does no harm",
                    path.display()
                ));
                return false;
            }
        }
    }
}

/// Remove the replaced installer's shortcuts (and their folders, when left empty) and its Apps &
/// Features entry ([`crate::extras::Extras`]'s `previous_shortcuts` and `previous_entry`). Before
/// this install adds its own shortcuts, which may have the same names.
pub(crate) fn take_over(spec: &InstallerSpec, platform: &mut dyn Platform, out: &mut Output) {
    for &(folder, link) in spec.extras.previous_shortcuts {
        let Some(path) = previous_shortcut(platform, folder, link) else {
            continue;
        };
        if remove_file(&path, platform, out) == Removed::Now {
            out.info(format!(
                "removed {}, an earlier installer's",
                path.display()
            ));
        }
        if let Some(parent) = path.parent() {
            // Only when empty; the Programs folder or desktop itself is never empty.
            let _ = std::fs::remove_dir(parent);
        }
    }
    let Some(key) = spec.extras.previous_entry else {
        return;
    };
    match platform.delete_previous_entry(key) {
        Ok(true) => out.info(format!(
            "removed the earlier installer's Apps & Features entry {key}"
        )),
        Ok(false) => {}
        Err(err) => out.error(format!(
            "Could not remove the earlier {} from Apps & Features ({err:#}). Do not uninstall \
             that older entry: its uninstaller would remove files this one installed.",
            spec.app_name
        )),
    }
}

/// The shortcut `link` in `folder`: a `.lnk` file inside it, reached through no link.
fn previous_shortcut(
    platform: &mut dyn Platform,
    folder: crate::system::Folder,
    link: &str,
) -> Option<PathBuf> {
    let root = platform.folder(folder).ok()?;
    let path = in_dir(&root, &link.replace('\\', "/"))?;
    let is_lnk = path
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("lnk"));
    let parent_real = path
        .parent()
        .is_some_and(|parent| parent == root || is_real_dir_below(&root, parent));
    let file = std::fs::symlink_metadata(&path).is_ok_and(|m| m.is_file() && !is_link(&m));
    (is_lnk && parent_real && file).then_some(path)
}
