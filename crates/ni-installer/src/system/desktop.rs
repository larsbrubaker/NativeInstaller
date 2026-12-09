//! The Windows calls only a desktop app's install makes ([`crate::extras::Extras`]'s
//! `no_logon_task`, `file_types`, `thumbnail_handler` and `previous_entry`): starting the app
//! unelevated as the desktop's user, registering and removing its file types and thumbnail
//! handler (and telling Explorer), and removing the Apps & Features entry of the installer it
//! replaces.

use std::path::Path;

use windows::Win32::UI::Shell::{SHChangeNotify, SHCNE_ASSOCCHANGED, SHCNF_IDLIST};
use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
use windows_sys::Win32::Security::{TOKEN_DUPLICATE, TOKEN_QUERY};
use windows_sys::Win32::System::Environment::{CreateEnvironmentBlock, DestroyEnvironmentBlock};
use windows_sys::Win32::System::Threading::{
    CreateProcessW, DeleteProcThreadAttributeList, InitializeProcThreadAttributeList, OpenProcess,
    OpenProcessToken, UpdateProcThreadAttribute, CREATE_UNICODE_ENVIRONMENT,
    EXTENDED_STARTUPINFO_PRESENT, LPPROC_THREAD_ATTRIBUTE_LIST, PROCESS_CREATE_PROCESS,
    PROCESS_INFORMATION, PROCESS_QUERY_LIMITED_INFORMATION, PROC_THREAD_ATTRIBUTE_PARENT_PROCESS,
    STARTUPINFOEXW,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{GetShellWindow, GetWindowThreadProcessId};

use super::{registry, wide};
use crate::extras::FileType;
use crate::layout;
use crate::thumbnail::{self, ThumbnailHandler};

/// Register `types` for every user, opened by the app exe `app`. The caller tells Explorer
/// ([`associations_changed`]).
pub fn register_file_types(app: &Path, types: &[FileType]) -> anyhow::Result<()> {
    for file_type in types {
        let values = layout::file_type_values(app, file_type)
            .ok_or_else(|| anyhow::anyhow!("{file_type:?} is not a file extension and a ProgID"))?;
        for (key, name, data) in values {
            registry::set_string(&key, &name, &data)
                .map_err(|err| anyhow::anyhow!("writing HKLM\\{key}: {err}"))?;
        }
    }
    Ok(())
}

/// Remove what [`register_file_types`] wrote: each ProgID's key and its one value in the
/// extension's "Open with" list. Never the extension's key, nor another app's value in it.
pub fn unregister_file_types(types: &[FileType]) -> anyhow::Result<()> {
    let mut failed = Vec::new();
    for file_type in types.iter().filter(|t| layout::file_type_is_plain(t)) {
        let key = layout::prog_id_key(file_type);
        if let Err(err) = registry::delete_key(&key) {
            failed.push(format!("HKLM\\{key}: {err}"));
        }
        let open_with = layout::open_with_key(file_type);
        if let Err(err) = registry::delete_value(&open_with, file_type.prog_id) {
            failed.push(format!("HKLM\\{open_with}\\{}: {err}", file_type.prog_id));
        }
    }
    if !failed.is_empty() {
        anyhow::bail!("removing {}", failed.join("; "));
    }
    Ok(())
}

/// Register the thumbnail handler whose DLL is in the install dir `dir`, under HKLM. The caller
/// tells Explorer ([`associations_changed`]).
pub fn register_thumbnail_handler(dir: &Path, handler: &ThumbnailHandler) -> anyhow::Result<()> {
    thumbnail::register(&mut registry::Hklm, dir, handler)
}

/// Remove what [`register_thumbnail_handler`] wrote, never another app's handler.
pub fn unregister_thumbnail_handler(handler: &ThumbnailHandler) -> anyhow::Result<()> {
    thumbnail::unregister(&mut registry::Hklm, handler)
}

/// Explorer re-reads the file types and their handlers (icons, "Open with", thumbnails) now
/// rather than at the next sign-in.
pub fn associations_changed() {
    // SAFETY: a documented event with no items.
    unsafe { SHChangeNotify(SHCNE_ASSOCCHANGED, SHCNF_IDLIST, None, None) };
}

/// Remove another installer's Apps & Features entry `key` wherever it is (HKLM's two views,
/// HKCU): whether there was one. Every place is tried, though one fails.
pub fn delete_previous_entry(key: &str) -> anyhow::Result<bool> {
    layout::delete_previous_entry_with(key, registry::delete_key_in)
}

/// Start `exe` with `arguments` in `dir` as the desktop's signed-in user, unelevated: as a child
/// of the desktop shell's process (Explorer), whose token and environment it gets. Setup runs
/// elevated, perhaps as an administrator who only approved the prompt; the app must never run as
/// that. With no shell to start it from (no one signed in), it is not started at all.
pub fn launch_unelevated(exe: &Path, arguments: &str, dir: &Path) -> anyhow::Result<()> {
    // SAFETY: no arguments; a null window when there is no shell.
    let shell = unsafe { GetShellWindow() };
    if shell.is_null() {
        anyhow::bail!("no one's desktop is running to start it from");
    }
    let mut pid = 0u32;
    // SAFETY: a window handle and an out-pointer.
    unsafe { GetWindowThreadProcessId(shell, &mut pid) };
    if pid == 0 {
        anyhow::bail!("could not find the desktop's process");
    }
    // SAFETY: the access a child's parent needs, and to read its token; closed below.
    let parent = unsafe {
        OpenProcess(
            PROCESS_CREATE_PROCESS | PROCESS_QUERY_LIMITED_INFORMATION,
            0,
            pid,
        )
    };
    if parent.is_null() {
        anyhow::bail!(
            "opening the desktop's process: {}",
            std::io::Error::last_os_error()
        );
    }
    let started = start_child_of(parent, exe, arguments, dir);
    // SAFETY: opened above, closed once.
    unsafe { CloseHandle(parent) };
    started
}

fn start_child_of(parent: HANDLE, exe: &Path, arguments: &str, dir: &Path) -> anyhow::Result<()> {
    let mut size = 0usize;
    // SAFETY: a null list asks for the size of a one-attribute list.
    unsafe { InitializeProcThreadAttributeList(std::ptr::null_mut(), 1, 0, &mut size) };
    // usize-aligned, as the list holds pointers.
    let mut buffer = vec![0usize; size.div_ceil(std::mem::size_of::<usize>()).max(1)];
    let list: LPPROC_THREAD_ATTRIBUTE_LIST = buffer.as_mut_ptr().cast();
    // SAFETY: `list` is `size` bytes.
    if unsafe { InitializeProcThreadAttributeList(list, 1, 0, &mut size) } == 0 {
        anyhow::bail!("{}", std::io::Error::last_os_error());
    }
    // SAFETY: `parent` is an open process handle that outlives the list's use below.
    let updated = unsafe {
        UpdateProcThreadAttribute(
            list,
            0,
            PROC_THREAD_ATTRIBUTE_PARENT_PROCESS as usize,
            (&parent as *const HANDLE).cast(),
            std::mem::size_of::<HANDLE>(),
            std::ptr::null_mut(),
            std::ptr::null(),
        )
    } != 0;
    let started = if updated {
        create(list, parent, exe, arguments, dir)
    } else {
        Err(anyhow::anyhow!("{}", std::io::Error::last_os_error()))
    };
    // SAFETY: initialised above, deleted once, before `buffer` is freed.
    unsafe { DeleteProcThreadAttributeList(list) };
    started
}

fn create(
    list: LPPROC_THREAD_ATTRIBUTE_LIST,
    parent: HANDLE,
    exe: &Path,
    arguments: &str,
    dir: &Path,
) -> anyhow::Result<()> {
    // The user's own environment (their %TEMP%, %APPDATA%), never this elevated process's, which
    // may be another account's: without it, the app is not started, as with no shell.
    let environment = user_environment(parent)?;
    let flags = EXTENDED_STARTUPINFO_PRESENT | CREATE_UNICODE_ENVIRONMENT;
    let exe_wide = wide(&exe.display().to_string());
    let mut command_line = wide(&format!("\"{}\" {arguments}", exe.display()));
    let dir_wide = wide(&dir.display().to_string());
    let startup = STARTUPINFOEXW {
        StartupInfo: windows_sys::Win32::System::Threading::STARTUPINFOW {
            cb: std::mem::size_of::<STARTUPINFOEXW>() as u32,
            ..Default::default()
        },
        lpAttributeList: list,
    };
    let mut process = PROCESS_INFORMATION::default();
    // SAFETY: NUL-terminated strings, a writable command line, an initialised attribute list and
    // an environment block from CreateEnvironmentBlock.
    let ok = unsafe {
        CreateProcessW(
            exe_wide.as_ptr(),
            command_line.as_mut_ptr(),
            std::ptr::null(),
            std::ptr::null(),
            0,
            flags,
            environment,
            dir_wide.as_ptr(),
            (&startup as *const STARTUPINFOEXW).cast(),
            &mut process,
        )
    } != 0;
    let error = std::io::Error::last_os_error();
    // SAFETY: made by CreateEnvironmentBlock, destroyed once.
    unsafe { DestroyEnvironmentBlock(environment) };
    if !ok {
        anyhow::bail!("starting {}: {error}", exe.display());
    }
    // SAFETY: handles CreateProcessW opened, closed once; the app runs on.
    unsafe {
        CloseHandle(process.hThread);
        CloseHandle(process.hProcess);
    }
    Ok(())
}

/// The environment of `process`'s user, for the caller to destroy.
fn user_environment(process: HANDLE) -> anyhow::Result<*mut core::ffi::c_void> {
    let mut token: HANDLE = std::ptr::null_mut();
    // SAFETY: an open process handle; the token is closed below.
    if unsafe { OpenProcessToken(process, TOKEN_QUERY | TOKEN_DUPLICATE, &mut token) } == 0 {
        anyhow::bail!(
            "reading the desktop user's token: {}",
            std::io::Error::last_os_error()
        );
    }
    let mut environment = std::ptr::null_mut();
    // SAFETY: an open token and an out-pointer; the block is destroyed by the caller.
    let ok = unsafe { CreateEnvironmentBlock(&mut environment, token, 0) } != 0;
    let error = std::io::Error::last_os_error();
    // SAFETY: opened above, closed once.
    unsafe { CloseHandle(token) };
    if !ok || environment.is_null() {
        anyhow::bail!("making the desktop user's environment: {error}");
    }
    Ok(environment)
}
