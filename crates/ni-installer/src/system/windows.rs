//! The Windows calls Setup makes besides the registry, the process list, Task Scheduler and
//! folder permissions (their own files beside this one): where DLLs load from, elevation, the
//! console user, shortcuts, the Apps & Features entry, files replaced at the next restart,
//! running a prerequisite's installer with a time limit, waiting for a process, and message
//! boxes.

use std::marker::PhantomData;
use std::path::{Path, PathBuf};
use std::time::Duration;

use windows::core::{Interface, HSTRING};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize, IPersistFile,
    CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED,
};
use windows::Win32::UI::Shell::{
    FOLDERID_CommonPrograms, FOLDERID_PublicDesktop, IShellLinkW, SHGetKnownFolderPath, ShellLink,
    KF_FLAG_DEFAULT,
};
use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
use windows_sys::Win32::Security::{
    GetTokenInformation, TokenElevation, TOKEN_ELEVATION, TOKEN_QUERY,
};
use windows_sys::Win32::Storage::FileSystem::{
    MoveFileExW, MOVEFILE_DELAY_UNTIL_REBOOT, MOVEFILE_REPLACE_EXISTING,
};
use windows_sys::Win32::System::LibraryLoader::{
    SetDefaultDllDirectories, LOAD_LIBRARY_SEARCH_SYSTEM32,
};
use windows_sys::Win32::System::RemoteDesktop::{
    WTSDomainName, WTSFreeMemory, WTSQuerySessionInformationW, WTSUserName,
    WTS_CURRENT_SERVER_HANDLE, WTS_CURRENT_SESSION, WTS_INFO_CLASS,
};
use windows_sys::Win32::System::Threading::{
    GetCurrentProcess, OpenProcess, OpenProcessToken, WaitForSingleObject, PROCESS_SYNCHRONIZE,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    MessageBoxW, IDYES, MB_ICONERROR, MB_ICONINFORMATION, MB_ICONQUESTION, MB_OK, MB_SETFOREGROUND,
    MB_YESNO,
};

use super::registry;
use super::{from_wide_ptr, wide, Folder, InstalledEntry, Shortcut, UninstallEntry};

/// Load DLLs only from System32 from here on. Setup runs elevated, often from a Downloads folder
/// where a planted `version.dll` or the like would otherwise be loaded into it. The linker flag
/// `/DEPENDENTLOADFLAG` (build.rs) covers the DLLs Windows loads before `main`.
pub fn harden_dll_search() {
    // SAFETY: a documented flag; it only narrows where later LoadLibrary calls look. A failure
    // (Windows older than 8 without KB2533623) leaves the default search, nothing worse.
    unsafe { SetDefaultDllDirectories(LOAD_LIBRARY_SEARCH_SYSTEM32) };
}

/// Is this process elevated ("Run as administrator")?
pub fn is_elevated() -> bool {
    let mut token: HANDLE = std::ptr::null_mut();
    // SAFETY: the current process's token, query access only; closed below.
    if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) } == 0 {
        return false;
    }
    let mut elevation = TOKEN_ELEVATION::default();
    let mut size = 0;
    // SAFETY: `elevation` is the size passed.
    let ok = unsafe {
        GetTokenInformation(
            token,
            TokenElevation,
            (&mut elevation as *mut TOKEN_ELEVATION).cast(),
            std::mem::size_of::<TOKEN_ELEVATION>() as u32,
            &mut size,
        )
    };
    // SAFETY: opened above, closed once.
    unsafe { CloseHandle(token) };
    ok != 0 && elevation.TokenIsElevated != 0
}

/// `DOMAIN\user` of whoever is signed in to this desktop session: the user who started Setup,
/// whichever admin account approved the elevation.
pub fn interactive_user() -> Option<String> {
    let user = session_string(WTSUserName)?;
    let domain = session_string(WTSDomainName).unwrap_or_default();
    Some(if domain.is_empty() {
        user
    } else {
        format!(r"{domain}\{user}")
    })
}

fn session_string(class: WTS_INFO_CLASS) -> Option<String> {
    let mut buffer: *mut u16 = std::ptr::null_mut();
    let mut bytes = 0u32;
    // SAFETY: this session on this server; the API allocates the buffer.
    let ok = unsafe {
        WTSQuerySessionInformationW(
            WTS_CURRENT_SERVER_HANDLE,
            WTS_CURRENT_SESSION,
            class,
            &mut buffer,
            &mut bytes,
        )
    } != 0;
    if !ok || buffer.is_null() {
        return None;
    }
    // SAFETY: a NUL-terminated string from the API.
    let text = unsafe { from_wide_ptr(buffer) };
    // SAFETY: allocated by WTSQuerySessionInformationW, freed once.
    unsafe { WTSFreeMemory(buffer.cast()) };
    text.filter(|text| !text.is_empty())
}

/// COM on this thread, single-threaded as the shell wants it.
struct Com(PhantomData<*const ()>);

impl Com {
    fn init() -> anyhow::Result<Self> {
        // SAFETY: paired with CoUninitialize on drop, on this thread.
        unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }.ok()?;
        Ok(Com(PhantomData))
    }
}

impl Drop for Com {
    fn drop(&mut self) {
        // SAFETY: initialised by `init` on this thread.
        unsafe { CoUninitialize() };
    }
}

/// The all-users Start-menu Programs folder or desktop.
pub fn known_folder(folder: Folder) -> anyhow::Result<PathBuf> {
    let id = match folder {
        Folder::Programs => &FOLDERID_CommonPrograms,
        Folder::Desktop => &FOLDERID_PublicDesktop,
    };
    // SAFETY: a known-folder id; the returned string is freed below.
    let path = unsafe { SHGetKnownFolderPath(id, KF_FLAG_DEFAULT, None) }?;
    // SAFETY: a NUL-terminated string from the shell.
    let text = unsafe { path.to_string() };
    // SAFETY: allocated by the shell with CoTaskMemAlloc, freed once.
    unsafe { CoTaskMemFree(Some(path.0 as *const _)) };
    Ok(PathBuf::from(text?))
}

/// Write the `.lnk` at `link`.
pub fn create_shortcut(link: &Path, shortcut: &Shortcut) -> anyhow::Result<()> {
    let _com = Com::init()?;
    // SAFETY: COM is initialised on this thread; every string is an HSTRING that outlives the
    // call it is passed to.
    unsafe {
        let shell_link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER)?;
        shell_link.SetPath(&HSTRING::from(shortcut.target.as_os_str()))?;
        shell_link.SetArguments(&HSTRING::from(shortcut.arguments))?;
        shell_link.SetWorkingDirectory(&HSTRING::from(shortcut.work_dir.as_os_str()))?;
        shell_link.SetIconLocation(&HSTRING::from(shortcut.icon.as_os_str()), 0)?;
        shell_link.SetDescription(&HSTRING::from(shortcut.description))?;
        let file: IPersistFile = shell_link.cast()?;
        file.Save(&HSTRING::from(link.as_os_str()), true)?;
    }
    Ok(())
}

/// The Apps & Features entry under `key`, `None` when there is none.
pub fn read_entry(key: &str) -> Option<InstalledEntry> {
    let version = registry::get_string(key, "DisplayVersion").filter(|v| !v.is_empty());
    let location = registry::get_string(key, "InstallLocation")
        .filter(|l| !l.is_empty())
        .map(|l| PathBuf::from(l.trim_end_matches('\\')));
    (version.is_some() || location.is_some()).then_some(InstalledEntry { version, location })
}

/// (Re)write the Apps & Features entry under `key`, replacing every value an earlier install
/// left in it.
pub fn write_entry(key: &str, entry: &UninstallEntry) -> anyhow::Result<()> {
    registry::delete_key(key)?;
    let location = format!("{}\\", entry.location.display());
    let uninstaller = format!("\"{}\"", entry.uninstaller.display());
    for (name, value) in [
        ("DisplayName", entry.display_name.as_str()),
        ("DisplayVersion", entry.version.as_str()),
        ("Publisher", entry.publisher),
        ("InstallLocation", location.as_str()),
        ("DisplayIcon", &entry.icon.display().to_string()),
        ("UninstallString", uninstaller.as_str()),
        ("QuietUninstallString", &format!("{uninstaller} /SILENT")),
        ("InstallDate", entry.install_date.as_str()),
    ] {
        registry::set_string(key, name, value)?;
    }
    for (name, value) in [
        ("NoModify", 1),
        ("NoRepair", 1),
        ("EstimatedSize", entry.size_kb),
    ] {
        registry::set_dword(key, name, value)?;
    }
    Ok(())
}

pub fn delete_entry(key: &str) -> anyhow::Result<()> {
    Ok(registry::delete_key(key)?)
}

/// The app's account as Setup recorded it under HKLM `key`, `value` (a SID string): `Ok(None)`
/// before the first install, `Err` when the value is there but could not be read.
pub fn stored_account(key: &str, value: &str) -> anyhow::Result<Option<String>> {
    Ok(registry::read_string(key, value)
        .map_err(|err| anyhow::anyhow!("reading HKLM\\{key}\\{value}: {err}"))?
        .filter(|sid| !sid.trim().is_empty()))
}

/// Record the app's account (a SID string), once its data folder is secured for it.
pub fn store_account(key: &str, value: &str, sid: &str) -> anyhow::Result<()> {
    registry::set_string(key, value, sid)
        .map_err(|err| anyhow::anyhow!("writing HKLM\\{key}\\{value}: {err}"))
}

/// Remove Setup's own key (the app's account) on uninstall.
pub fn forget_account(key: &str) -> anyhow::Result<()> {
    Ok(registry::delete_key(key)?)
}

/// Record how the last unattended update went (an [`crate::apply_update::UpdateResult`], as
/// JSON) under the product's key, where the app reads it and only administrators can write.
pub fn store_update_result(key: &str, json: &str) -> anyhow::Result<()> {
    let value = crate::apply_update::RESULT_VALUE;
    registry::set_string(key, value, json)
        .map_err(|err| anyhow::anyhow!("writing HKLM\\{key}\\{value}: {err}"))
}

/// Have Windows move `from` over `to` (or delete it, with no `to`) at the next restart: for a
/// file still in use now.
pub fn at_restart(from: &Path, to: Option<&Path>) -> anyhow::Result<()> {
    let from_wide = wide(&from.display().to_string());
    let to_wide = to.map(|to| wide(&to.display().to_string()));
    // SAFETY: NUL-terminated paths; a null target deletes.
    let ok = unsafe {
        MoveFileExW(
            from_wide.as_ptr(),
            to_wide.as_ref().map_or(std::ptr::null(), |to| to.as_ptr()),
            MOVEFILE_DELAY_UNTIL_REBOOT | MOVEFILE_REPLACE_EXISTING,
        )
    } != 0;
    if !ok {
        anyhow::bail!(
            "scheduling {} for the next restart: {}",
            from.display(),
            std::io::Error::last_os_error()
        );
    }
    Ok(())
}

/// Run `exe` in its own folder and wait for it, at most `limit`: its exit code, or `None` when it
/// ran out of time and was stopped, with every process it started (it is put in a job object for
/// that). An installer that opens a window of its own and waits on it would otherwise hold Setup
/// for good, as an installer run without its silent switches can.
pub fn run_limited(exe: &Path, args: &[&str], limit: Duration) -> anyhow::Result<Option<i32>> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::System::JobObjects::{
        AssignProcessToJobObject, CreateJobObjectW, TerminateJobObject,
    };

    // SAFETY: an unnamed job with default security; closed below.
    let job = unsafe { CreateJobObjectW(std::ptr::null(), std::ptr::null()) };
    let mut command = std::process::Command::new(exe);
    command.args(args);
    if let Some(dir) = exe.parent() {
        // An unpacked installer reads the files it installs from beside it.
        command.current_dir(dir);
    }
    let mut child = command.spawn()?;
    if !job.is_null() {
        // SAFETY: an open job and the child's process handle. What it starts from now on is in
        // the job too.
        unsafe { AssignProcessToJobObject(job, child.as_raw_handle()) };
    }
    let deadline = std::time::Instant::now() + limit;
    let code = loop {
        if let Some(status) = child.try_wait()? {
            break Some(status.code().unwrap_or(-1));
        }
        if std::time::Instant::now() >= deadline {
            if job.is_null() {
                let _ = child.kill();
            } else {
                // SAFETY: an open job handle.
                unsafe { TerminateJobObject(job, 1) };
            }
            let _ = child.wait();
            break None;
        }
        std::thread::sleep(Duration::from_millis(250));
    };
    if !job.is_null() {
        // SAFETY: opened above, closed once.
        unsafe { CloseHandle(job) };
    }
    Ok(code)
}

/// Wait up to `limit` for process `pid` to exit (it may be gone already).
pub fn wait_for_exit(pid: u32, limit: Duration) {
    // SAFETY: wait access only; closed below.
    let handle = unsafe { OpenProcess(PROCESS_SYNCHRONIZE, 0, pid) };
    if handle.is_null() {
        return;
    }
    let millis = u32::try_from(limit.as_millis()).unwrap_or(u32::MAX);
    // SAFETY: an open process handle.
    unsafe { WaitForSingleObject(handle, millis) };
    // SAFETY: opened above, closed once.
    unsafe { CloseHandle(handle) };
}

/// A yes-or-no message box, for when there is no window to ask in. `false` when none could show.
pub fn ask(title: &str, text: &str) -> bool {
    let (title, text) = (wide(title), wide(text));
    // SAFETY: NUL-terminated strings, no owner window.
    let answer = unsafe {
        MessageBoxW(
            std::ptr::null_mut(),
            text.as_ptr(),
            title.as_ptr(),
            MB_YESNO | MB_ICONQUESTION | MB_SETFOREGROUND,
        )
    };
    answer == IDYES
}

/// A message box, for when there is no window to say it in.
pub fn message(title: &str, text: &str, error: bool) {
    let (title, text) = (wide(title), wide(text));
    let icon = if error {
        MB_ICONERROR
    } else {
        MB_ICONINFORMATION
    };
    // SAFETY: NUL-terminated strings, no owner window.
    unsafe {
        MessageBoxW(
            std::ptr::null_mut(),
            text.as_ptr(),
            title.as_ptr(),
            MB_OK | icon | MB_SETFOREGROUND,
        )
    };
}
