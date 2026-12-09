//! Deleting a file or empty folder another installer left in the install dir, through a handle
//! that is checked before the delete: Setup runs elevated, and a user who can write in the
//! install dir could swap a folder on the path for a junction between a path check and a delete
//! by path. The handle is opened on the link itself, never through it (a link is refused), and
//! its final path, with every junction above it resolved, must still be inside the install dir;
//! the delete then goes through that same handle, so it is the object checked that goes.

use std::os::windows::ffi::OsStringExt;
use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
use std::os::windows::io::AsRawHandle;
use std::path::Path;

use windows_sys::Win32::Storage::FileSystem::{
    FileDispositionInfo, FileDispositionInfoEx, GetFinalPathNameByHandleW,
    SetFileInformationByHandle, DELETE, FILE_ATTRIBUTE_REPARSE_POINT, FILE_DISPOSITION_FLAG_DELETE,
    FILE_DISPOSITION_FLAG_IGNORE_READONLY_ATTRIBUTE, FILE_DISPOSITION_FLAG_POSIX_SEMANTICS,
    FILE_DISPOSITION_INFO, FILE_DISPOSITION_INFO_EX, FILE_FLAG_BACKUP_SEMANTICS,
    FILE_FLAG_OPEN_REPARSE_POINT, FILE_READ_ATTRIBUTES, FILE_SHARE_DELETE, FILE_SHARE_READ,
    FILE_SHARE_WRITE, VOLUME_NAME_DOS,
};

/// Delete the file or empty folder `path` now, only if it is not a link or junction and is
/// inside `dir` once every junction is resolved. Never at the next restart.
pub fn delete_inside(dir: &Path, path: &Path) -> std::io::Result<()> {
    let root = final_path(&open(dir, FILE_READ_ATTRIBUTES, 0)?)?;
    let target = open(
        path,
        DELETE | FILE_READ_ATTRIBUTES,
        FILE_FLAG_OPEN_REPARSE_POINT,
    )?;
    if target.metadata()?.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
        return Err(refused(path, "a link or junction, not followed"));
    }
    let at = final_path(&target)?;
    let inside = at
        .to_lowercase()
        .strip_prefix(&root.to_lowercase())
        .is_some_and(|rest| rest.starts_with('\\') && rest.len() > 1);
    if !inside {
        return Err(refused(path, &format!("it is at {at}, outside {root}")));
    }
    dispose(&target)
}

/// `path` itself (a link is opened, not followed, with `FILE_FLAG_OPEN_REPARSE_POINT` in
/// `flags`), a folder as well as a file.
fn open(path: &Path, access: u32, flags: u32) -> std::io::Result<std::fs::File> {
    std::fs::OpenOptions::new()
        .access_mode(access)
        .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | flags)
        .open(path)
}

/// Where the object open as `file` is, every junction and link above it resolved.
fn final_path(file: &std::fs::File) -> std::io::Result<String> {
    let mut buffer = vec![0u16; 512];
    loop {
        // SAFETY: an open handle and a buffer of the length given.
        let len = unsafe {
            GetFinalPathNameByHandleW(
                file.as_raw_handle(),
                buffer.as_mut_ptr(),
                buffer.len() as u32,
                VOLUME_NAME_DOS,
            )
        } as usize;
        if len == 0 {
            return Err(std::io::Error::last_os_error());
        }
        if len < buffer.len() {
            buffer.truncate(len);
            let text = std::ffi::OsString::from_wide(&buffer);
            return Ok(text.to_string_lossy().trim_end_matches('\\').to_owned());
        }
        // Too small: `len` is the size needed, with the NUL.
        buffer.resize(len, 0);
    }
}

/// Mark the object open as `file` for deletion, which happens as the handle closes. POSIX
/// semantics free the name at once and a read-only file goes too, where the file system has
/// them (Windows 10 1709 on); the plain disposition elsewhere.
fn dispose(file: &std::fs::File) -> std::io::Result<()> {
    let ex = FILE_DISPOSITION_INFO_EX {
        Flags: FILE_DISPOSITION_FLAG_DELETE
            | FILE_DISPOSITION_FLAG_POSIX_SEMANTICS
            | FILE_DISPOSITION_FLAG_IGNORE_READONLY_ATTRIBUTE,
    };
    // SAFETY: an open handle with DELETE access and a struct of the size given.
    let ok = unsafe {
        SetFileInformationByHandle(
            file.as_raw_handle(),
            FileDispositionInfoEx,
            (&ex as *const FILE_DISPOSITION_INFO_EX).cast(),
            std::mem::size_of::<FILE_DISPOSITION_INFO_EX>() as u32,
        )
    } != 0;
    if ok {
        return Ok(());
    }
    let err = std::io::Error::last_os_error();
    // ERROR_INVALID_PARAMETER, ERROR_INVALID_FUNCTION, ERROR_NOT_SUPPORTED: no Ex here.
    if !matches!(err.raw_os_error(), Some(87 | 1 | 50)) {
        return Err(err);
    }
    let plain = FILE_DISPOSITION_INFO { DeleteFile: true };
    // SAFETY: as above.
    let ok = unsafe {
        SetFileInformationByHandle(
            file.as_raw_handle(),
            FileDispositionInfo,
            (&plain as *const FILE_DISPOSITION_INFO).cast(),
            std::mem::size_of::<FILE_DISPOSITION_INFO>() as u32,
        )
    } != 0;
    if ok {
        Ok(())
    } else {
        Err(std::io::Error::last_os_error())
    }
}

fn refused(path: &Path, why: &str) -> std::io::Error {
    std::io::Error::new(
        std::io::ErrorKind::PermissionDenied,
        format!("{}: {why}", path.display()),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A path through a junction in the install dir resolves outside it: refused, and what the
    /// junction points at stays.
    #[test]
    fn a_path_through_a_junction_out_of_the_dir_is_refused() {
        let temp = tempfile::tempdir().unwrap();
        let (dir, outside) = (temp.path().join("app"), temp.path().join("precious"));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::create_dir_all(&outside).unwrap();
        std::fs::write(outside.join("keep.txt"), b"keep").unwrap();
        let made = std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(dir.join("runtimes"))
            .arg(&outside)
            .output()
            .unwrap();
        assert!(made.status.success(), "{made:?}");

        let err = delete_inside(&dir, &dir.join("runtimes").join("keep.txt")).unwrap_err();
        assert!(err.to_string().contains("outside"), "{err}");
        assert!(outside.join("keep.txt").exists());
        let err = delete_inside(&dir, &dir.join("runtimes")).unwrap_err();
        assert!(err.to_string().contains("link or junction"), "{err}");
        assert!(dir.join("runtimes").exists());

        std::fs::write(dir.join("old.dll"), b"inno").unwrap();
        delete_inside(&dir, &dir.join("old.dll")).unwrap();
        assert!(!dir.join("old.dll").exists());
        assert!(
            delete_inside(&dir, &dir).is_err(),
            "never the install dir itself"
        );
    }
}
