//! Reading and writing HKLM registry values, for the Apps & Features entry ([`super::read_entry`],
//! [`super::write_entry`]) and the app's account ([`super::stored_account`]), a desktop app's file
//! types and the entry of the installer it replaces (`desktop.rs`), a thumbnail handler ([`Hklm`]),
//! and a product's own machine settings ([`read_dword`], [`set_dword`], [`delete_value`]).
//! Setup is a 64-bit process, and every read and write asks for the 64-bit view, so
//! HKLM\SOFTWARE is the real one, not WOW6432Node.

use windows_sys::Win32::Foundation::{ERROR_FILE_NOT_FOUND, ERROR_SUCCESS};
use windows_sys::Win32::System::Registry::{
    RegCloseKey, RegCreateKeyExW, RegDeleteKeyExW, RegDeleteTreeW, RegDeleteValueW, RegGetValueW,
    RegOpenKeyExW, RegQueryInfoKeyW, RegSetValueExW, HKEY, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE,
    KEY_QUERY_VALUE, KEY_SET_VALUE, KEY_WOW64_64KEY, REG_BINARY, REG_DWORD, REG_EXPAND_SZ,
    REG_MULTI_SZ, REG_OPTION_NON_VOLATILE, REG_QWORD, REG_SZ, REG_VALUE_TYPE, RRF_NOEXPAND,
    RRF_RT_ANY, RRF_RT_REG_SZ, RRF_SUBKEY_WOW6464KEY,
};

use super::wide;

fn error(code: u32) -> std::io::Error {
    std::io::Error::from_raw_os_error(code as i32)
}

/// A REG_SZ value under HKLM, `None` when it (or its key) does not exist.
pub fn get_string(key: &str, name: &str) -> Option<String> {
    read_string(key, name).ok().flatten()
}

/// A REG_SZ value under HKLM: `Ok(None)` when it (or its key) does not exist, `Err` when it
/// could not be read (access denied, the wrong type, ...). The app's account depends on the
/// difference: a value Setup could not read must not be taken for one that is absent.
pub fn read_string(key: &str, name: &str) -> std::io::Result<Option<String>> {
    let (key, name) = (wide(key), wide(name));
    let flags = RRF_RT_REG_SZ | RRF_SUBKEY_WOW6464KEY;
    let mut bytes: u32 = 0;
    // SAFETY: valid NUL-terminated strings; a null buffer asks for the size.
    let status = unsafe {
        RegGetValueW(
            HKEY_LOCAL_MACHINE,
            key.as_ptr(),
            name.as_ptr(),
            flags,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            &mut bytes,
        )
    };
    match status {
        ERROR_SUCCESS => {}
        ERROR_FILE_NOT_FOUND => return Ok(None),
        status => return Err(error(status)),
    }
    let mut buffer = vec![0u16; (bytes as usize).div_ceil(2).max(1)];
    // SAFETY: `buffer` holds at least `bytes` bytes.
    let status = unsafe {
        RegGetValueW(
            HKEY_LOCAL_MACHINE,
            key.as_ptr(),
            name.as_ptr(),
            flags,
            std::ptr::null_mut(),
            buffer.as_mut_ptr().cast(),
            &mut bytes,
        )
    };
    match status {
        ERROR_SUCCESS => {}
        ERROR_FILE_NOT_FOUND => return Ok(None),
        status => return Err(error(status)),
    }
    let len = buffer.iter().position(|&c| c == 0).unwrap_or(buffer.len());
    Ok(Some(String::from_utf16_lossy(&buffer[..len])))
}

/// A 32-bit number under HKLM: a REG_DWORD, or four bytes of REG_BINARY (as some policy tools
/// write one). `Ok(None)` when it (or its key) does not exist; `Err` when it could not be read
/// (access denied, ...), so a value Setup could not read is never taken for one that is absent.
/// A value of any other type or size is an [`std::io::ErrorKind::InvalidData`] error that says
/// what it is ("a REG_SZ").
pub fn read_dword(key: &str, name: &str) -> std::io::Result<Option<u32>> {
    let (key, name) = (wide(key), wide(name));
    // Any type, never expanded, so the type read is the one stored.
    let flags = RRF_RT_ANY | RRF_NOEXPAND | RRF_SUBKEY_WOW6464KEY;
    let mut kind: REG_VALUE_TYPE = 0;
    let mut bytes: u32 = 0;
    // SAFETY: valid NUL-terminated strings and out-pointers; a null buffer asks for the type and
    // size.
    let status = unsafe {
        RegGetValueW(
            HKEY_LOCAL_MACHINE,
            key.as_ptr(),
            name.as_ptr(),
            flags,
            &mut kind,
            std::ptr::null_mut(),
            &mut bytes,
        )
    };
    match status {
        ERROR_SUCCESS => {}
        ERROR_FILE_NOT_FOUND => return Ok(None),
        status => return Err(error(status)),
    }
    let mut buffer = vec![0u8; bytes as usize];
    // SAFETY: `buffer` holds `bytes` bytes, the size just read.
    let status = unsafe {
        RegGetValueW(
            HKEY_LOCAL_MACHINE,
            key.as_ptr(),
            name.as_ptr(),
            flags,
            &mut kind,
            buffer.as_mut_ptr().cast(),
            &mut bytes,
        )
    };
    match status {
        ERROR_SUCCESS => {}
        ERROR_FILE_NOT_FOUND => return Ok(None),
        status => return Err(error(status)),
    }
    buffer.truncate(bytes as usize);
    dword_from(kind, &buffer).map(Some)
}

/// The number in a value of type `kind` holding `bytes`: a 4-byte REG_DWORD or REG_BINARY.
fn dword_from(kind: REG_VALUE_TYPE, bytes: &[u8]) -> std::io::Result<u32> {
    if let (REG_DWORD | REG_BINARY, Ok(four)) = (kind, <[u8; 4]>::try_from(bytes)) {
        return Ok(u32::from_le_bytes(four));
    }
    let what = match kind {
        REG_DWORD => "REG_DWORD".to_owned(),
        REG_BINARY => "REG_BINARY".to_owned(),
        REG_SZ => "REG_SZ".to_owned(),
        REG_EXPAND_SZ => "REG_EXPAND_SZ".to_owned(),
        REG_MULTI_SZ => "REG_MULTI_SZ".to_owned(),
        REG_QWORD => "REG_QWORD".to_owned(),
        other => format!("type {other}"),
    };
    Err(std::io::Error::new(
        std::io::ErrorKind::InvalidData,
        format!(
            "it is a {what} of {} bytes, not a 32-bit number (a REG_DWORD)",
            bytes.len()
        ),
    ))
}

/// Delete the value `name` of an HKLM key, and only it (a product's setting, a file type's
/// "Open with" entry); a value (or key) that does not exist is not an error.
pub fn delete_value(key: &str, name: &str) -> std::io::Result<()> {
    let (key, name) = (wide(key), wide(name));
    let mut handle: HKEY = std::ptr::null_mut();
    // SAFETY: a NUL-terminated subkey of a predefined root and a valid out-pointer.
    let status = unsafe {
        RegOpenKeyExW(
            HKEY_LOCAL_MACHINE,
            key.as_ptr(),
            0,
            KEY_SET_VALUE | KEY_WOW64_64KEY,
            &mut handle,
        )
    };
    match status {
        ERROR_SUCCESS => {}
        ERROR_FILE_NOT_FOUND => return Ok(()),
        status => return Err(error(status)),
    }
    // SAFETY: `handle` is open; `name` is NUL-terminated.
    let status = unsafe { RegDeleteValueW(handle, name.as_ptr()) };
    // SAFETY: opened above, closed once.
    unsafe { RegCloseKey(handle) };
    match status {
        ERROR_SUCCESS | ERROR_FILE_NOT_FOUND => Ok(()),
        status => Err(error(status)),
    }
}

/// Set a REG_DWORD value under HKLM, creating the key if needed.
pub fn set_dword(key: &str, name: &str, value: u32) -> std::io::Result<()> {
    set_raw(key, name, REG_DWORD, &value.to_le_bytes())
}

/// Set a REG_SZ value under HKLM, creating the key if needed.
pub fn set_string(key: &str, name: &str, value: &str) -> std::io::Result<()> {
    let bytes: Vec<u8> = wide(value).iter().flat_map(|u| u.to_le_bytes()).collect();
    set_raw(key, name, REG_SZ, &bytes)
}

/// Delete an HKLM key with its values and subkeys; one that does not exist is not an error.
pub fn delete_key(key: &str) -> std::io::Result<()> {
    delete_key_in(false, key).map(|_| ())
}

/// Delete a key of HKLM, or of HKCU with `current_user`, with its values and subkeys: whether it
/// was there.
pub fn delete_key_in(current_user: bool, key: &str) -> std::io::Result<bool> {
    let root = if current_user {
        HKEY_CURRENT_USER
    } else {
        HKEY_LOCAL_MACHINE
    };
    let key = wide(key);
    // SAFETY: a NUL-terminated subkey of a predefined root.
    let status = unsafe { RegDeleteTreeW(root, key.as_ptr()) };
    match status {
        ERROR_SUCCESS => Ok(true),
        ERROR_FILE_NOT_FOUND => Ok(false),
        status => Err(error(status)),
    }
}

/// Delete an HKLM key only when it holds no values and no subkeys; one that does not exist is
/// not an error. (`RegDeleteKeyExW` alone would take a key's values with it.)
pub fn delete_if_empty(key: &str) -> std::io::Result<()> {
    let key = wide(key);
    let mut handle: HKEY = std::ptr::null_mut();
    // SAFETY: a NUL-terminated subkey of a predefined root and a valid out-pointer.
    let status = unsafe {
        RegOpenKeyExW(
            HKEY_LOCAL_MACHINE,
            key.as_ptr(),
            0,
            KEY_QUERY_VALUE | KEY_WOW64_64KEY,
            &mut handle,
        )
    };
    match status {
        ERROR_SUCCESS => {}
        ERROR_FILE_NOT_FOUND => return Ok(()),
        status => return Err(error(status)),
    }
    let (mut subkeys, mut values) = (0u32, 0u32);
    // SAFETY: `handle` is open; only the two counts are asked for.
    let status = unsafe {
        RegQueryInfoKeyW(
            handle,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null(),
            &mut subkeys,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            &mut values,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
        )
    };
    // SAFETY: opened above, closed once.
    unsafe { RegCloseKey(handle) };
    if status != ERROR_SUCCESS {
        return Err(error(status));
    }
    if subkeys != 0 || values != 0 {
        return Ok(());
    }
    // SAFETY: a NUL-terminated subkey of a predefined root.
    match unsafe { RegDeleteKeyExW(HKEY_LOCAL_MACHINE, key.as_ptr(), KEY_WOW64_64KEY, 0) } {
        ERROR_SUCCESS | ERROR_FILE_NOT_FOUND => Ok(()),
        status => Err(error(status)),
    }
}

/// The real HKLM, for [`crate::thumbnail`].
pub struct Hklm;

impl crate::thumbnail::Registry for Hklm {
    fn read_string(&mut self, key: &str, name: &str) -> std::io::Result<Option<String>> {
        read_string(key, name)
    }
    fn set_string(&mut self, key: &str, name: &str, data: &str) -> std::io::Result<()> {
        set_string(key, name, data)
    }
    fn delete_tree(&mut self, key: &str) -> std::io::Result<()> {
        delete_key(key)
    }
    fn delete_if_empty(&mut self, key: &str) -> std::io::Result<()> {
        delete_if_empty(key)
    }
}

fn set_raw(key: &str, name: &str, kind: u32, data: &[u8]) -> std::io::Result<()> {
    let (key, name) = (wide(key), wide(name));
    let len = u32::try_from(data.len()).map_err(|_| std::io::ErrorKind::InvalidInput)?;
    let mut handle: HKEY = std::ptr::null_mut();
    // SAFETY: valid strings and out-pointer; no class or security attributes.
    let status = unsafe {
        RegCreateKeyExW(
            HKEY_LOCAL_MACHINE,
            key.as_ptr(),
            0,
            std::ptr::null(),
            REG_OPTION_NON_VOLATILE,
            KEY_SET_VALUE | KEY_WOW64_64KEY,
            std::ptr::null(),
            &mut handle,
            std::ptr::null_mut(),
        )
    };
    if status != ERROR_SUCCESS {
        return Err(error(status));
    }
    // SAFETY: `handle` is open; `data` is `len` bytes.
    let status = unsafe { RegSetValueExW(handle, name.as_ptr(), 0, kind, data.as_ptr(), len) };
    // SAFETY: opened above, closed once.
    unsafe { RegCloseKey(handle) };
    if status != ERROR_SUCCESS {
        return Err(error(status));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const CURRENT_VERSION: &str = r"SOFTWARE\Microsoft\Windows NT\CurrentVersion";

    /// Read-only: a REG_DWORD every Windows 10 and 11 has, a REG_SZ that is not one, and a value
    /// that is not there.
    #[test]
    fn a_dword_is_read_and_absent_and_other_types_are_told_apart() {
        assert!(read_dword(CURRENT_VERSION, "CurrentMajorVersionNumber")
            .unwrap()
            .is_some_and(|major| major >= 10));
        let not_a_number = read_dword(CURRENT_VERSION, "ProductName").unwrap_err();
        assert_eq!(not_a_number.kind(), std::io::ErrorKind::InvalidData);
        assert!(
            not_a_number.to_string().contains("REG_SZ"),
            "{not_a_number}"
        );
        assert_eq!(
            read_dword(CURRENT_VERSION, "NativeInstallerNoSuchValue").unwrap(),
            None
        );
        assert_eq!(
            read_dword(r"SOFTWARE\NativeInstallerNoSuchKey", "x").unwrap(),
            None
        );
    }

    /// A number is a REG_DWORD or four bytes of REG_BINARY (as some policy tools write it);
    /// anything else is not one, and says what it is.
    #[test]
    fn a_dword_is_a_reg_dword_or_four_bytes_of_reg_binary() {
        assert_eq!(dword_from(REG_DWORD, &[0x95, 0, 0, 0]).unwrap(), 0x95);
        assert_eq!(dword_from(REG_BINARY, &[0x91, 0, 0, 0]).unwrap(), 0x91);
        assert_eq!(dword_from(REG_BINARY, &[1, 2, 3, 4]).unwrap(), 0x0403_0201);
        for (kind, bytes, says) in [
            (REG_BINARY, &[0x91u8, 0][..], "REG_BINARY of 2 bytes"),
            (REG_BINARY, &[0x91, 0, 0, 0, 0][..], "REG_BINARY of 5 bytes"),
            (REG_DWORD, &[0x91, 0][..], "REG_DWORD of 2 bytes"),
            (REG_SZ, &[0x39, 0, 0x31, 0][..], "REG_SZ"),
            (REG_QWORD, &[0; 8][..], "REG_QWORD"),
            (REG_EXPAND_SZ, &[0; 4][..], "REG_EXPAND_SZ"),
            (REG_MULTI_SZ, &[0; 4][..], "REG_MULTI_SZ"),
            (99, &[0; 4][..], "type 99"),
        ] {
            let err = dword_from(kind, bytes).unwrap_err();
            assert_eq!(err.kind(), std::io::ErrorKind::InvalidData);
            assert!(err.to_string().contains(says), "{err} / {says}");
        }
    }

    /// Deleting what is not there changes nothing and is not an error.
    #[test]
    fn deleting_a_missing_value_or_key_is_not_an_error() {
        delete_value(r"SOFTWARE\NativeInstallerNoSuchKey", "x").unwrap();
        delete_if_empty(r"SOFTWARE\NativeInstallerNoSuchKey").unwrap();
        // A key with values (and subkeys) is never deleted as empty.
        delete_if_empty(CURRENT_VERSION).unwrap();
        assert!(read_dword(CURRENT_VERSION, "CurrentMajorVersionNumber")
            .unwrap()
            .is_some());
    }
}
