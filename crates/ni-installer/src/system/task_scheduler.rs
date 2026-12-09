//! Task Scheduler through its COM API (`ITaskService`), the one `schtasks.exe` is built on:
//! register a task from its XML (the logon task in the user's session, the update task as
//! SYSTEM), read it back, run, stop and delete a task in the root folder. Called only by
//! [`crate::logon_task::Scheduler`].
//!
//! Each call connects afresh on the calling thread. That is what lets the scheduler run each one
//! on a thread of its own and abandon it if the service has stopped answering.

use std::marker::PhantomData;

use windows::core::{BSTR, HRESULT};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoInitializeSecurity, CoUninitialize, CLSCTX_INPROC_SERVER,
    COINIT_MULTITHREADED, EOAC_NONE, RPC_C_AUTHN_LEVEL_PKT_PRIVACY, RPC_C_IMP_LEVEL_IMPERSONATE,
};
use windows::Win32::System::TaskScheduler::{
    IRegisteredTask, ITaskFolder, ITaskService, TaskScheduler, TASK_CREATE_OR_UPDATE,
    TASK_LOGON_INTERACTIVE_TOKEN, TASK_LOGON_SERVICE_ACCOUNT, TASK_LOGON_TYPE,
};
use windows::Win32::System::Variant::VARIANT;

/// `HRESULT_FROM_WIN32(ERROR_FILE_NOT_FOUND)`: there is no task by that name.
const NOT_FOUND: HRESULT = HRESULT(0x8007_0002_u32 as i32);

/// COM on this thread, from `CoInitializeEx` to `CoUninitialize`. Not `Send`: it must be dropped
/// on the thread that made it.
struct Com(PhantomData<*const ()>);

impl Com {
    fn init() -> windows::core::Result<Self> {
        // SAFETY: paired with CoUninitialize when the value drops, on the same thread.
        unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }.ok()?;
        // The process-wide security the Task Scheduler samples set: encrypted calls, and the
        // service may impersonate this process. Only the first call in a process counts; later
        // ones fail with RPC_E_TOO_LATE, which is fine. Any other failure is ignored too: COM
        // then keeps its default security, under which these calls still work, and an error
        // here would only stop the task's registration for nothing.
        // SAFETY: no pointers are passed but the documented nulls.
        let _ = unsafe {
            CoInitializeSecurity(
                None,
                -1,
                None,
                None,
                RPC_C_AUTHN_LEVEL_PKT_PRIVACY,
                RPC_C_IMP_LEVEL_IMPERSONATE,
                None,
                EOAC_NONE,
                None,
            )
        };
        Ok(Com(PhantomData))
    }
}

impl Drop for Com {
    fn drop(&mut self) {
        // SAFETY: COM was initialised on this thread by `init`.
        unsafe { CoUninitialize() };
    }
}

/// The root task folder (`\`) on this PC. The folder is released before COM is uninitialised:
/// fields drop in order.
struct Root {
    folder: ITaskFolder,
    _com: Com,
}

impl Root {
    fn open() -> windows::core::Result<Self> {
        let com = Com::init()?;
        // SAFETY: COM is initialised on this thread; the VARIANTs are empty (this PC, the
        // current user).
        let folder = unsafe {
            let service: ITaskService =
                CoCreateInstance(&TaskScheduler, None, CLSCTX_INPROC_SERVER)?;
            let none = VARIANT::default();
            service.Connect(&none, &none, &none, &none)?;
            service.GetFolder(&BSTR::from(r"\"))?
        };
        Ok(Self { folder, _com: com })
    }

    /// The task `name`, `None` when there is none.
    fn task(&self, name: &str) -> windows::core::Result<Option<IRegisteredTask>> {
        // SAFETY: a connected folder and a BSTR that outlives the call.
        match unsafe { self.folder.GetTask(&BSTR::from(name)) } {
            Ok(task) => Ok(Some(task)),
            Err(err) if err.code() == NOT_FOUND => Ok(None),
            Err(err) => Err(err),
        }
    }
}

fn missing(name: &str) -> anyhow::Error {
    anyhow::anyhow!("there is no task \"{name}\"")
}

/// Create or replace the task `name` from its XML definition (`schtasks /Create /F /XML`). The
/// definition's principal says whose logon session it runs in.
pub fn register(name: &str, xml: &str) -> anyhow::Result<()> {
    register_as(name, xml, TASK_LOGON_INTERACTIVE_TOKEN)
}

/// Create or replace the task `name`, whose definition's principal is SYSTEM (`S-1-5-18`), from
/// its XML. Its security descriptor is in the definition too.
pub fn register_system(name: &str, xml: &str) -> anyhow::Result<()> {
    register_as(name, xml, TASK_LOGON_SERVICE_ACCOUNT)
}

fn register_as(name: &str, xml: &str, logon: TASK_LOGON_TYPE) -> anyhow::Result<()> {
    let root = Root::open()?;
    let none = VARIANT::default();
    // SAFETY: a connected folder; the BSTRs and VARIANTs outlive the call. The empty user and
    // security descriptor leave both as the definition gives them.
    unsafe {
        root.folder.RegisterTask(
            &BSTR::from(name),
            &BSTR::from(xml),
            TASK_CREATE_OR_UPDATE.0,
            &none,
            &none,
            logon,
            &none,
        )
    }?;
    Ok(())
}

/// The task's XML definition (`schtasks /Query /XML`), `None` when there is no such task.
pub fn xml(name: &str) -> anyhow::Result<Option<String>> {
    let root = Root::open()?;
    let Some(task) = root.task(name)? else {
        return Ok(None);
    };
    // SAFETY: a task from the connected folder.
    Ok(Some(unsafe { task.Xml() }?.to_string()))
}

/// Start the task now (`schtasks /Run`).
pub fn run(name: &str) -> anyhow::Result<()> {
    let root = Root::open()?;
    let task = root.task(name)?.ok_or_else(|| missing(name))?;
    // SAFETY: a task from the connected folder; no parameters.
    unsafe { task.Run(&VARIANT::default()) }?;
    Ok(())
}

/// Stop every running instance of the task (`schtasks /End`).
pub fn stop(name: &str) -> anyhow::Result<()> {
    let root = Root::open()?;
    let task = root.task(name)?.ok_or_else(|| missing(name))?;
    // SAFETY: a task from the connected folder; the flags are reserved.
    unsafe { task.Stop(0) }?;
    Ok(())
}

/// Delete the task (`schtasks /Delete /F`). `false` when there was none.
pub fn delete(name: &str) -> anyhow::Result<bool> {
    let root = Root::open()?;
    // SAFETY: a connected folder and a BSTR that outlives the call.
    match unsafe { root.folder.DeleteTask(&BSTR::from(name), 0) } {
        Ok(()) => Ok(true),
        Err(err) if err.code() == NOT_FOUND => Ok(false),
        Err(err) => Err(err.into()),
    }
}
