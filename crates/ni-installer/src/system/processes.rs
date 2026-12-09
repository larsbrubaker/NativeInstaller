//! Stopping the app by image name, with the processes it started (`taskkill /IM <exe> /F
//! /T`), before Setup replaces its exe or removes it ([`crate::logon_task::stop_processes`]).

use std::time::Duration;

use windows_sys::Win32::Foundation::{
    CloseHandle, ERROR_ACCESS_DENIED, FILETIME, HANDLE, INVALID_HANDLE_VALUE, WAIT_OBJECT_0,
};
use windows_sys::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W, TH32CS_SNAPPROCESS,
};
use windows_sys::Win32::System::Threading::{
    GetCurrentProcessId, GetProcessTimes, OpenProcess, TerminateProcess, WaitForSingleObject,
    PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE, PROCESS_TERMINATE,
};

/// How long to wait for a killed process to be gone, so that Setup can
/// overwrite its exe straight after.
const EXIT_WAIT: Duration = Duration::from_secs(10);

/// One process in a snapshot.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Process {
    pub pid: u32,
    pub parent: u32,
    pub image: String,
}

/// Every process running now.
fn snapshot() -> anyhow::Result<Vec<Process>> {
    // SAFETY: a process snapshot; the handle is closed below.
    let snap = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) };
    if snap == INVALID_HANDLE_VALUE {
        anyhow::bail!(
            "CreateToolhelp32Snapshot: {}",
            std::io::Error::last_os_error()
        );
    }
    let mut entry = PROCESSENTRY32W {
        dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32,
        // SAFETY: a plain C struct of integers and a u16 array, for which all-zero is valid.
        ..unsafe { std::mem::zeroed() }
    };
    let mut processes = Vec::new();
    // SAFETY: `entry` has its size set, as the API requires.
    let mut more = unsafe { Process32FirstW(snap, &mut entry) } != 0;
    while more {
        let len = entry
            .szExeFile
            .iter()
            .position(|&c| c == 0)
            .unwrap_or(entry.szExeFile.len());
        processes.push(Process {
            pid: entry.th32ProcessID,
            parent: entry.th32ParentProcessID,
            image: String::from_utf16_lossy(&entry.szExeFile[..len]),
        });
        // SAFETY: as above.
        more = unsafe { Process32NextW(snap, &mut entry) } != 0;
    }
    // SAFETY: opened above, closed once.
    unsafe { CloseHandle(snap) };
    Ok(processes)
}

/// When `pid` started (FILETIME ticks), `None` when it cannot be opened.
fn started(pid: u32) -> Option<u64> {
    // SAFETY: query access only; the handle is closed below.
    let handle = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
    if handle.is_null() {
        return None;
    }
    let mut times = [FILETIME {
        dwLowDateTime: 0,
        dwHighDateTime: 0,
    }; 4];
    let [created, exited, kernel, user] = &mut times;
    // SAFETY: four valid out-pointers.
    let ok = unsafe { GetProcessTimes(handle, created, exited, kernel, user) } != 0;
    // SAFETY: opened above, closed once.
    unsafe { CloseHandle(handle) };
    let created = times[0];
    ok.then(|| (u64::from(created.dwHighDateTime) << 32) | u64::from(created.dwLowDateTime))
}

/// The processes to kill for `image`: each one running it, then the
/// processes it started, theirs, and so on, parents before children (a
/// parent killed first cannot start a replacement child). This process is
/// never one of them.
///
/// A child is recognised by its parent's pid, and Windows reuses pids: a
/// process whose parent pid belongs to a process that started *after* it
/// was started by an earlier, exited process, and is left alone.
/// `started` gives a process's start time, `None` when it can't be read.
pub fn tree(
    processes: &[Process],
    image: &str,
    me: u32,
    started: impl Fn(u32) -> Option<u64>,
) -> Vec<u32> {
    let mut order: Vec<u32> = processes
        .iter()
        .filter(|p| p.pid != me && p.image.eq_ignore_ascii_case(image))
        .map(|p| p.pid)
        .collect();
    let mut taken: std::collections::HashSet<u32> = order.iter().copied().collect();
    let mut next = 0;
    while next < order.len() {
        let parent = order[next];
        next += 1;
        let parent_started = started(parent);
        // Reading a start time opens the process, so it is read only for a
        // process that names `parent` as its parent.
        let reused = |pid: u32| match (parent_started, started(pid)) {
            (Some(parent), Some(child)) => child < parent,
            _ => false,
        };
        for child in processes {
            if child.parent == parent
                && child.pid != me
                && child.pid != parent
                && !reused(child.pid)
                && taken.insert(child.pid)
            {
                order.push(child.pid);
            }
        }
    }
    order
}

/// Kill one process and wait for it to be gone. `Ok(false)` when it was
/// already on its way out: Windows refuses to terminate a process that is
/// exiting, or has exited while something still holds a handle to it (which
/// keeps it in the snapshot), with "Access is denied".
fn kill(pid: u32) -> anyhow::Result<bool> {
    // SAFETY: terminate and wait access; the handle is closed below.
    let handle: HANDLE = unsafe { OpenProcess(PROCESS_TERMINATE | PROCESS_SYNCHRONIZE, 0, pid) };
    if handle.is_null() {
        anyhow::bail!("pid {pid}: {}", std::io::Error::last_os_error());
    }
    // SAFETY: an open process handle with synchronize access.
    let gone =
        || unsafe { WaitForSingleObject(handle, EXIT_WAIT.as_millis() as u32) } == WAIT_OBJECT_0;
    // SAFETY: an open process handle with terminate access.
    let result = if unsafe { TerminateProcess(handle, 1) } == 0 {
        let err = std::io::Error::last_os_error();
        if err.raw_os_error() == Some(ERROR_ACCESS_DENIED as i32) && gone() {
            Ok(false)
        } else {
            Err(anyhow::anyhow!("pid {pid}: {err}"))
        }
    } else if !gone() {
        Err(anyhow::anyhow!(
            "pid {pid}: still running {} s after it was killed",
            EXIT_WAIT.as_secs()
        ))
    } else {
        Ok(true)
    };
    // SAFETY: opened above, closed once.
    unsafe { CloseHandle(handle) };
    result
}

/// Whether any process runs `image`. When the process list can't be read it says yes, so a
/// failed upgrade still tries to start the app again ([`crate::install`]).
pub fn is_running(image: &str) -> bool {
    snapshot().map_or(true, |processes| {
        processes
            .iter()
            .any(|p| p.image.eq_ignore_ascii_case(image))
    })
}

/// Kill every process running `image`, with the processes it started.
/// Returns how many were killed (one that was exiting anyway is not
/// counted); an error names each one that could not be.
pub fn kill_tree(image: &str) -> anyhow::Result<usize> {
    // SAFETY: no arguments.
    let me = unsafe { GetCurrentProcessId() };
    let pids = tree(&snapshot()?, image, me, started);
    let mut killed = 0;
    let mut failures = Vec::new();
    for &pid in &pids {
        match kill(pid) {
            Ok(true) => killed += 1,
            Ok(false) => {}
            Err(err) => failures.push(format!("{err:#}")),
        }
    }
    if !failures.is_empty() {
        anyhow::bail!("could not stop {image}: {}", failures.join("; "));
    }
    Ok(killed)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn process(pid: u32, parent: u32, image: &str) -> Process {
        Process {
            pid,
            parent,
            image: image.to_owned(),
        }
    }

    #[test]
    fn the_tree_is_every_match_then_its_descendants_parents_first() {
        let processes = [
            process(4, 0, "System"),
            process(10, 4, "svchost.exe"),
            process(20, 10, "SAMPLE-APP.EXE"),
            process(30, 20, "notepad.exe"),
            process(40, 30, "calc.exe"),
            process(50, 4, "explorer.exe"),
            process(60, 50, "sample-app.exe"),
        ];
        let started = |pid: u32| Some(u64::from(pid));
        assert_eq!(
            tree(&processes, "sample-app.exe", 999, started),
            [20, 60, 30, 40]
        );
        assert_eq!(tree(&processes, "notepad.exe", 999, started), [30, 40]);
        assert!(tree(&processes, "nothing.exe", 999, started).is_empty());
    }

    #[test]
    fn a_child_older_than_its_parent_had_a_reused_parent_pid() {
        // pid 20 exited; its pid went to the app, which started after 30.
        let processes = [
            process(20, 4, "sample-app.exe"),
            process(30, 20, "notepad.exe"),
        ];
        let started = |pid: u32| match pid {
            20 => Some(500),
            30 => Some(100),
            _ => None,
        };
        assert_eq!(tree(&processes, "sample-app.exe", 999, started), [20]);
        // Start times that can't be read don't protect a child.
        assert_eq!(tree(&processes, "sample-app.exe", 999, |_| None), [20, 30]);
    }

    #[test]
    fn only_the_tree_and_its_children_are_opened_for_start_times() {
        let processes = [
            process(4, 0, "System"),
            process(10, 4, "svchost.exe"),
            process(30, 10, "sample-app.exe"),
            process(40, 30, "notepad.exe"),
            process(50, 4, "explorer.exe"),
        ];
        let read = std::cell::RefCell::new(Vec::new());
        let started = |pid: u32| {
            read.borrow_mut().push(pid);
            Some(u64::from(pid))
        };
        assert_eq!(tree(&processes, "sample-app.exe", 999, started), [30, 40]);
        let mut read = read.into_inner();
        read.sort_unstable();
        read.dedup();
        assert_eq!(read, [30, 40]);
    }

    #[test]
    fn this_process_is_never_killed() {
        let processes = [
            process(7, 1, "sample-app-setup.exe"),
            process(8, 7, "sample-app-setup.exe"),
        ];
        assert_eq!(tree(&processes, "sample-app-setup.exe", 7, |_| None), [8]);
    }

    #[test]
    fn a_running_copy_is_killed_with_its_children() {
        // A uniquely named copy of a harmless system exe, so that nothing
        // else on the machine matches.
        let dir = tempfile::tempdir().unwrap();
        let image = format!("ni-kill-test-{}.exe", std::process::id());
        let exe = dir.path().join(&image);
        let system = std::env::var_os("SystemRoot").unwrap();
        std::fs::copy(
            std::path::Path::new(&system).join(r"System32\PING.EXE"),
            &exe,
        )
        .unwrap();
        let mut child = std::process::Command::new(&exe)
            .args(["-n", "60", "127.0.0.1"])
            .stdout(std::process::Stdio::null())
            .spawn()
            .unwrap();
        assert_eq!(kill_tree(&image).unwrap(), 1);
        assert!(
            child.try_wait().unwrap().is_some(),
            "gone once kill_tree returns"
        );
        assert_eq!(kill_tree(&image).unwrap(), 0);
    }

    /// The race CI hit (2026-10-07): a process that has exited, but whose
    /// handle is still open (here `child`'s), can still be in the snapshot,
    /// and terminating it fails with "Access is denied". It is gone, not a
    /// failure, and not a kill.
    #[test]
    fn an_exited_process_is_already_gone() {
        let system = std::env::var_os("SystemRoot").unwrap();
        let mut child =
            std::process::Command::new(std::path::Path::new(&system).join(r"System32\PING.EXE"))
                .args(["-n", "60", "127.0.0.1"])
                .stdout(std::process::Stdio::null())
                .spawn()
                .unwrap();
        child.kill().unwrap();
        child.wait().unwrap();
        assert!(!kill(child.id()).unwrap(), "already gone, not killed");
    }
}
