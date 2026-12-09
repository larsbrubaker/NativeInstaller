//! The operating system around the install: the Windows calls Setup makes (`windows.rs`: DLL
//! search, shortcuts, the Apps & Features entry, the console user, files replaced at the next
//! restart, message boxes, the prerequisites' installers; `desktop.rs`: a desktop app's file
//! types and thumbnail handler, unelevated start and predecessor's entry; `inside.rs`: deleting another installer's
//! leftovers through a checked handle; `permissions.rs`, `admin_only.rs` (the install folder for
//! the update task), `staged_file.rs` (the update helper's installer), `registry.rs`,
//! `processes.rs` and `task_scheduler.rs`), and stand-ins elsewhere (`portable.rs`) so the crate
//! builds and its logic tests anywhere. Every `unsafe` block of the installer is in this
//! module's Windows files.
//!
//! [`crate::platform::Host`] is the one caller for the install steps; the steps themselves see
//! only the [`crate::platform::Platform`] trait, so they run against a fake in tests.

use std::path::{Component, Path, PathBuf};

#[cfg(windows)]
mod desktop;
#[cfg(windows)]
pub use self::desktop::{
    associations_changed, delete_previous_entry, launch_unelevated, register_file_types,
    register_thumbnail_handler, unregister_file_types, unregister_thumbnail_handler,
};
#[cfg(windows)]
mod inside;
#[cfg(windows)]
pub use self::inside::delete_inside;
#[cfg(windows)]
mod admin_only;
#[cfg(windows)]
pub use self::admin_only::{check_admin_only, read_security, secure_install_dir};
#[cfg(windows)]
mod permissions;
#[cfg(windows)]
pub use self::permissions::{account_sid, grant_users_modify, secure_admin_only, secure_data_dir};
#[cfg(windows)]
pub mod processes;
#[cfg(windows)]
pub use self::processes::is_running;
#[cfg(windows)]
pub mod registry;
#[cfg(windows)]
mod staged_file;
#[cfg(windows)]
pub use self::staged_file::open_staged;
#[cfg(windows)]
pub mod task_scheduler;
#[cfg(windows)]
mod windows;
#[cfg(windows)]
pub use self::windows::*;

#[cfg(not(windows))]
mod portable;
#[cfg(not(windows))]
pub use self::portable::*;

/// The all-users folders the shortcuts go in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Folder {
    /// Start menu > Programs.
    Programs,
    Desktop,
}

/// A `.lnk` file's contents.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Shortcut<'a> {
    pub target: &'a Path,
    pub arguments: &'a str,
    pub work_dir: &'a Path,
    pub icon: &'a Path,
    pub description: &'a str,
}

/// What the Apps & Features entry says about an installed version.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstalledEntry {
    pub version: Option<String>,
    pub location: Option<PathBuf>,
}

/// The Apps & Features entry this installer writes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UninstallEntry {
    pub display_name: String,
    pub version: String,
    pub publisher: &'static str,
    pub location: PathBuf,
    pub icon: PathBuf,
    pub uninstaller: PathBuf,
    /// `yyyymmdd`.
    pub install_date: String,
    pub size_kb: u32,
}

/// Where `staged` is inside `data_dir`, by plain names only (no `..`, root or drive), down to a
/// file: what the update helper may open there (`open_staged`).
pub fn staged_relative(data_dir: &Path, staged: &Path) -> anyhow::Result<PathBuf> {
    let relative = staged
        .strip_prefix(data_dir)
        .map_err(|_| anyhow::anyhow!("{} is not in {}", staged.display(), data_dir.display()))?;
    let plain = relative
        .components()
        .all(|part| matches!(part, Component::Normal(_)));
    if relative.as_os_str().is_empty() || !plain {
        anyhow::bail!(
            "{} is not a file inside {}",
            staged.display(),
            data_dir.display()
        );
    }
    Ok(relative.to_path_buf())
}

/// `DOMAIN\user` of this process: the tests' account. Setup never uses it for the app, which
/// runs as the console user (an elevated Setup's own account may be an administrator's).
#[cfg(test)]
pub fn current_user() -> String {
    let var = |name: &str| std::env::var(name).unwrap_or_default();
    format!("{}\\{}", var("USERDOMAIN"), var("USERNAME"))
}

/// `text` as a NUL-terminated UTF-16 string for a `W` API.
#[cfg(windows)]
pub fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

/// A NUL-terminated UTF-16 string from an API, `None` for a null pointer.
///
/// # Safety
/// `ptr` is null or points at a NUL-terminated UTF-16 string.
#[cfg(windows)]
pub unsafe fn from_wide_ptr(ptr: *const u16) -> Option<String> {
    if ptr.is_null() {
        return None;
    }
    // SAFETY: the caller guarantees a NUL terminator.
    let len = (0..).take_while(|&i| unsafe { *ptr.add(i) } != 0).count();
    // SAFETY: `len` units before the terminator are readable.
    Some(String::from_utf16_lossy(unsafe {
        std::slice::from_raw_parts(ptr, len)
    }))
}
