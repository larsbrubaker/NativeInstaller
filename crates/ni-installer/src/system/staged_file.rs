//! Opening the installer the app left for the unattended update's helper ([`open_staged`],
//! `crate::apply_update`), which runs as SYSTEM, in a folder the app's account can write. That
//! account could put a junction or link on the way (to have SYSTEM read, or wait on, something
//! of its choosing), or a named pipe (to have its server impersonate SYSTEM). So the file is
//! opened only inside the product's data folder, by plain names; every folder on the way and the
//! file itself are opened as themselves, never what a junction or link points at; the file is
//! opened as a client that lets a pipe's server only identify it, read only, with no one else
//! writing; and the open handle must be a file on disk whose resolved path is the one named.
//! `portable.rs` checks the same with std, for the helper's tests.

use std::fs::File;
use std::os::windows::io::FromRawHandle;
use std::path::Path;

use anyhow::bail;
use windows_sys::Win32::Foundation::{CloseHandle, GENERIC_READ, HANDLE, INVALID_HANDLE_VALUE};
use windows_sys::Win32::Storage::FileSystem::{
    CreateFileW, GetFileInformationByHandle, GetFileType, GetFinalPathNameByHandleW,
    BY_HANDLE_FILE_INFORMATION, FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_REPARSE_POINT,
    FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, FILE_FLAG_SEQUENTIAL_SCAN,
    FILE_NAME_NORMALIZED, FILE_READ_ATTRIBUTES, FILE_SHARE_DELETE, FILE_SHARE_READ,
    FILE_SHARE_WRITE, FILE_TYPE_DISK, OPEN_EXISTING, SECURITY_IDENTIFICATION,
    SECURITY_SQOS_PRESENT, VOLUME_NAME_DOS,
};

use super::wide;

/// A handle closed on drop, until it becomes a `File`.
struct Handle(HANDLE);

impl Handle {
    fn into_file(mut self) -> File {
        let handle = std::mem::replace(&mut self.0, INVALID_HANDLE_VALUE);
        // SAFETY: an open file handle this owned alone; the `File` owns it from here.
        unsafe { File::from_raw_handle(handle) }
    }
}

impl Drop for Handle {
    fn drop(&mut self) {
        if self.0 != INVALID_HANDLE_VALUE {
            // SAFETY: opened by `open`, closed once.
            unsafe { CloseHandle(self.0) };
        }
    }
}

/// `path` itself (a junction or link, not what it points at), as a client that lets a named
/// pipe's server only identify, never impersonate, this process.
fn open(path: &Path, access: u32, share: u32, flags: u32) -> anyhow::Result<Handle> {
    let name = wide(&path.display().to_string());
    // SAFETY: a NUL-terminated path; no security attributes or template. Closed by `Handle`.
    let handle = unsafe {
        CreateFileW(
            name.as_ptr(),
            access,
            share,
            std::ptr::null(),
            OPEN_EXISTING,
            flags | FILE_FLAG_OPEN_REPARSE_POINT | SECURITY_SQOS_PRESENT | SECURITY_IDENTIFICATION,
            std::ptr::null_mut(),
        )
    };
    if handle == INVALID_HANDLE_VALUE {
        bail!(
            "opening {}: {}",
            path.display(),
            std::io::Error::last_os_error()
        );
    }
    Ok(Handle(handle))
}

fn attributes(handle: &Handle, path: &Path) -> anyhow::Result<u32> {
    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    // SAFETY: an open handle and an out-struct of the right type.
    if unsafe { GetFileInformationByHandle(handle.0, &mut info) } == 0 {
        bail!(
            "reading {}: {}",
            path.display(),
            std::io::Error::last_os_error()
        );
    }
    Ok(info.dwFileAttributes)
}

/// Where the open `handle` really is (`\\?\C:\...`).
fn final_path(handle: &Handle, path: &Path) -> anyhow::Result<String> {
    let mut buffer = vec![0u16; 512];
    loop {
        // SAFETY: an open handle; `buffer` holds the length passed.
        let len = unsafe {
            GetFinalPathNameByHandleW(
                handle.0,
                buffer.as_mut_ptr(),
                buffer.len() as u32,
                FILE_NAME_NORMALIZED | VOLUME_NAME_DOS,
            )
        } as usize;
        if len == 0 {
            bail!(
                "resolving {}: {}",
                path.display(),
                std::io::Error::last_os_error()
            );
        }
        if len < buffer.len() {
            return Ok(String::from_utf16_lossy(&buffer[..len]));
        }
        // Too small: `len` is the size needed, with its NUL.
        buffer.resize(len + 1, 0);
    }
}

/// The installer at `staged`, inside the product's data folder `data_dir`, opened for reading as
/// the module docs say. `Err` says why not (for the log; the helper's result says only that it
/// could not be read).
pub fn open_staged(data_dir: &Path, staged: &Path) -> anyhow::Result<File> {
    let relative = super::staged_relative(data_dir, staged)?;
    let any = FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE;
    // The data folder is Setup's, secured and never a link (`secure_data_dir`); where it really
    // is is what the file must resolve under.
    let root = open(
        data_dir,
        FILE_READ_ATTRIBUTES,
        any,
        FILE_FLAG_BACKUP_SEMANTICS,
    )?;
    if attributes(&root, data_dir)? & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
        bail!("{} is a junction or link", data_dir.display());
    }
    let root_path = final_path(&root, data_dir)?;
    let parts: Vec<_> = relative.components().collect();
    let mut at = data_dir.to_path_buf();
    for part in &parts[..parts.len() - 1] {
        at.push(part);
        let folder = open(&at, FILE_READ_ATTRIBUTES, any, FILE_FLAG_BACKUP_SEMANTICS)?;
        let found = attributes(&folder, &at)?;
        if found & FILE_ATTRIBUTE_REPARSE_POINT != 0 || found & FILE_ATTRIBUTE_DIRECTORY == 0 {
            bail!("{} is not a plain folder", at.display());
        }
    }
    // Read only, and no one may write it (or hold it open to) while it is copied.
    let file = open(
        staged,
        GENERIC_READ,
        FILE_SHARE_READ,
        FILE_FLAG_SEQUENTIAL_SCAN,
    )?;
    // SAFETY: an open handle.
    if unsafe { GetFileType(file.0) } != FILE_TYPE_DISK {
        bail!("{} is not a file on disk", staged.display());
    }
    if attributes(&file, staged)? & (FILE_ATTRIBUTE_REPARSE_POINT | FILE_ATTRIBUTE_DIRECTORY) != 0 {
        bail!("{} is not a plain file", staged.display());
    }
    let expected = Path::new(&root_path).join(&relative);
    let actual = final_path(&file, staged)?;
    if !actual.eq_ignore_ascii_case(&expected.display().to_string()) {
        bail!("{} is really {actual}", staged.display());
    }
    Ok(file.into_file())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn junction(link: &Path, target: &Path) {
        let made = std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(link)
            .arg(target)
            .output()
            .unwrap();
        assert!(made.status.success(), "{made:?}");
    }

    /// The file the app left opens; through a junction, the same name is refused, and so is a
    /// file outside the data folder.
    #[test]
    fn only_a_plain_file_inside_the_data_folder_opens() {
        let dir = tempfile::tempdir().unwrap();
        let data = dir.path().join("data");
        let plain = data.join("updates").join("9.9.9");
        std::fs::create_dir_all(&plain).unwrap();
        std::fs::write(plain.join("setup.exe"), b"MZ setup").unwrap();
        let mut opened = open_staged(&data, &plain.join("setup.exe")).expect("opens");
        let mut read = Vec::new();
        std::io::Read::read_to_end(&mut opened, &mut read).unwrap();
        assert_eq!(read, b"MZ setup");

        let elsewhere = dir.path().join("elsewhere");
        std::fs::create_dir_all(&elsewhere).unwrap();
        std::fs::write(elsewhere.join("setup.exe"), b"MZ other").unwrap();
        junction(&data.join("updates").join("9.9.8"), &elsewhere);
        let through = data.join("updates").join("9.9.8").join("setup.exe");
        assert!(open_staged(&data, &through).is_err());
        assert!(open_staged(&data, &elsewhere.join("setup.exe")).is_err());
    }
}
