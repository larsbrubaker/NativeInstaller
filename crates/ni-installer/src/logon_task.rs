//! The logon Scheduled Task that starts the app, every Task Scheduler call Setup makes (through
//! [`crate::system::task_scheduler`]), and stopping the running app.
//!
//! Each Task Scheduler call has a time limit. When the service hangs (event 7011 in the System
//! log), a call into it blocks forever in RPC (`schtasks` did too); an unbounded wait would
//! freeze Setup. A hung service only recovers after a reboot, and a normal reboot can hang on it
//! too (`shutdown /r /f /t 0` gets through).

use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::deadline;
use crate::output::Output;
use crate::spec::InstallerSpec;

pub const SCHEDULER_TIMEOUT: Duration = Duration::from_secs(30);

/// Where a copy of the task definition is kept, to register it by hand if Setup could not: in
/// the install dir, which the uninstaller cleans up.
pub fn xml_path(task_name: &str, app_dir: &Path) -> PathBuf {
    app_dir.join(format!("{task_name}.task.xml"))
}

pub(crate) fn xml_escape(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

/// The task definition. Registered from XML so that `ExecutionTimeLimit` can be disabled (the
/// default of 72 h would stop an app that runs all week). `InteractiveToken` is "run only when
/// the user is logged on": the app is a window on that user's desktop, and no password is
/// stored. `LeastPrivilege`: the app needs no administrator rights, so even when its account is
/// an administrator it runs unelevated. The action is the app exe itself, a windowed app, or its
/// supervisor ([`crate::extras::Extras::supervisor`]), or the program that runs either
/// ([`crate::extras::Extras::launch_through`]), started in the install dir.
pub fn task_xml(spec: &InstallerSpec, user: &str, app_dir: &Path) -> String {
    let user = xml_escape(user);
    let (command, arguments) = spec.launch_command(app_dir);
    let command = xml_escape(&command.display().to_string());
    let arguments = match arguments.as_str() {
        "" => String::new(),
        arguments => format!("\n      <Arguments>{}</Arguments>", xml_escape(arguments)),
    };
    let work_dir = xml_escape(&app_dir.display().to_string());
    let description = xml_escape(&format!(
        "Starts {} ({}) at logon.",
        spec.publisher_and_name(),
        spec.launched_exe()
    ));
    format!(
        r#"<Task version="1.4" xmlns="http://schemas.microsoft.com/windows/2004/02/mit/task">
  <RegistrationInfo>
    <Description>{description}</Description>
  </RegistrationInfo>
  <Triggers>
    <LogonTrigger>
      <Enabled>true</Enabled>
      <UserId>{user}</UserId>
    </LogonTrigger>
  </Triggers>
  <Principals>
    <Principal id="Author">
      <UserId>{user}</UserId>
      <LogonType>InteractiveToken</LogonType>
      <RunLevel>LeastPrivilege</RunLevel>
    </Principal>
  </Principals>
  <Settings>
    <MultipleInstancesPolicy>IgnoreNew</MultipleInstancesPolicy>
    <DisallowStartIfOnBatteries>false</DisallowStartIfOnBatteries>
    <StopIfGoingOnBatteries>false</StopIfGoingOnBatteries>
    <AllowHardTerminate>true</AllowHardTerminate>
    <StartWhenAvailable>false</StartWhenAvailable>
    <RunOnlyIfNetworkAvailable>false</RunOnlyIfNetworkAvailable>
    <IdleSettings>
      <StopOnIdleEnd>false</StopOnIdleEnd>
      <RestartOnIdle>false</RestartOnIdle>
    </IdleSettings>
    <AllowStartOnDemand>true</AllowStartOnDemand>
    <Enabled>true</Enabled>
    <Hidden>false</Hidden>
    <RunOnlyIfIdle>false</RunOnlyIfIdle>
    <WakeToRun>false</WakeToRun>
    <ExecutionTimeLimit>PT0S</ExecutionTimeLimit>
    <Priority>7</Priority>
  </Settings>
  <Actions Context="Author">
    <Exec>
      <Command>{command}</Command>{arguments}
      <WorkingDirectory>{work_dir}</WorkingDirectory>
    </Exec>
  </Actions>
</Task>
"#
    )
    .replace('\n', "\r\n")
}

/// The copy's file, as `schtasks /Create /XML` reads it: UTF-16 LE with a BOM and a declaration
/// that says so, the way `schtasks /Query /XML` writes it. Any user name or install path
/// survives, which an ANSI file would not.
pub fn utf16_file(xml: &str) -> Vec<u8> {
    let text = format!("<?xml version=\"1.0\" encoding=\"UTF-16\"?>\r\n{xml}");
    let mut bytes = vec![0xFF, 0xFE];
    bytes.extend(text.encode_utf16().flat_map(u16::to_le_bytes));
    bytes
}

/// The task definition's principal (`DOMAIN\user`, or the SID string Task Scheduler gives back),
/// from its XML; `None` when there is none. FOR THE LOG ONLY: any user can register a task under
/// our name, so the app's account comes from what Setup recorded in HKLM, never from here.
pub fn principal(xml: &str) -> Option<String> {
    let principals = &xml[xml.find("<Principals>")?..];
    let start = principals.find("<UserId>")? + "<UserId>".len();
    let end = start + principals[start..].find("</UserId>")?;
    let user = principals[start..end]
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&apos;", "'")
        .replace("&amp;", "&");
    Some(user.trim().to_owned()).filter(|user| !user.is_empty())
}

/// Why Task Scheduler could not be used.
pub fn hung_message() -> String {
    format!(
        "Windows Task Scheduler is not responding (it did not answer within {} seconds).\n\n\
         Restart the PC. If a normal restart hangs, run \"shutdown /r /f /t 0\" from an \
         administrator command prompt. Afterwards check that \"schtasks /query\" answers \
         straight away",
        SCHEDULER_TIMEOUT.as_secs()
    )
}

/// Task Scheduler's calls, made here and nowhere else.
#[cfg(windows)]
use crate::system::task_scheduler as api;

#[cfg(not(windows))]
mod api {
    fn windows_only<T>() -> anyhow::Result<T> {
        anyhow::bail!("Task Scheduler is Windows only")
    }
    pub fn register(_name: &str, _xml: &str) -> anyhow::Result<()> {
        windows_only()
    }
    pub fn register_system(_name: &str, _xml: &str) -> anyhow::Result<()> {
        windows_only()
    }
    pub fn xml(_name: &str) -> anyhow::Result<Option<String>> {
        windows_only()
    }
    pub fn run(_name: &str) -> anyhow::Result<()> {
        windows_only()
    }
    pub fn stop(_name: &str) -> anyhow::Result<()> {
        windows_only()
    }
    pub fn delete(_name: &str) -> anyhow::Result<bool> {
        windows_only()
    }
}

/// Why a Task Scheduler call gave no answer.
#[derive(Debug)]
pub enum SchedulerError {
    /// The service did not answer in time, on this call or an earlier one.
    Hung,
    /// It answered with an error.
    Failed(anyhow::Error),
}

/// The logon task's Task Scheduler calls, each with a time limit, and after one timeout no more.
pub struct Scheduler {
    /// The task's name in Task Scheduler ([`InstallerSpec::task_name`]).
    task_name: &'static str,
    timeout: Duration,
    hung: bool,
}

impl Scheduler {
    pub fn new(task_name: &'static str) -> Self {
        Self {
            task_name,
            timeout: SCHEDULER_TIMEOUT,
            hung: false,
        }
    }

    pub fn task_name(&self) -> &'static str {
        self.task_name
    }

    pub fn hung(&self) -> bool {
        self.hung
    }

    /// Task Scheduler stopped answering another scheduler's call: this one makes none either.
    pub fn mark_hung(&mut self) {
        self.hung = true;
    }

    /// Create or replace the task from its definition.
    pub fn register(&mut self, xml: &str, out: &mut Output) -> Result<(), SchedulerError> {
        let (name, xml) = (self.task_name, xml.to_owned());
        self.call("register", out, move || api::register(name, &xml))
    }

    /// Create or replace a task that runs as SYSTEM from its definition (the update task,
    /// [`crate::update_task`]).
    pub fn register_system(&mut self, xml: &str, out: &mut Output) -> Result<(), SchedulerError> {
        let (name, xml) = (self.task_name, xml.to_owned());
        self.call("register", out, move || api::register_system(name, &xml))
    }

    /// The task's definition, `None` when there is none.
    pub fn query(&mut self, out: &mut Output) -> Result<Option<String>, SchedulerError> {
        let name = self.task_name;
        self.call("query", out, move || api::xml(name))
    }

    /// Start the task now.
    pub fn start(&mut self, out: &mut Output) -> Result<(), SchedulerError> {
        let name = self.task_name;
        self.call("run", out, move || api::run(name))
    }

    /// Stop the task's running instance.
    pub fn end(&mut self, out: &mut Output) -> Result<(), SchedulerError> {
        let name = self.task_name;
        self.call("end", out, move || api::stop(name))
    }

    /// Delete the task; `false` when there was none.
    pub fn delete(&mut self, out: &mut Output) -> Result<bool, SchedulerError> {
        let name = self.task_name;
        self.call("delete", out, move || api::delete(name))
    }

    fn call<T: Send + 'static>(
        &mut self,
        what: &str,
        out: &mut Output,
        work: impl FnOnce() -> anyhow::Result<T> + Send + 'static,
    ) -> Result<T, SchedulerError> {
        let shown = format!("Task Scheduler {what} \"{}\"", self.task_name);
        if self.hung {
            out.info(format!(
                "{shown}: skipped, Task Scheduler already timed out."
            ));
            return Err(SchedulerError::Hung);
        }
        match deadline::run(self.timeout, work) {
            None => {
                self.hung = true;
                out.info(format!(
                    "{shown}: no answer within {} s. Task Scheduler is not responding.",
                    self.timeout.as_secs()
                ));
                Err(SchedulerError::Hung)
            }
            Some(Ok(value)) => {
                out.info(format!("{shown}: done"));
                Ok(value)
            }
            Some(Err(err)) => {
                out.info(format!("{shown}: {err:#}"));
                Err(SchedulerError::Failed(err))
            }
        }
    }
}

/// Register (or replace) the task for `user` (`DOMAIN\user`), running the app in `app_dir`.
/// A failure is reported to the operator: the app then just doesn't start at logon.
pub fn register(
    spec: &InstallerSpec,
    app_dir: &Path,
    user: &str,
    scheduler: &mut Scheduler,
    out: &mut Output,
) -> bool {
    let (task_name, noun) = (scheduler.task_name(), spec.wording.noun);
    let path = xml_path(task_name, app_dir);
    let path_text = path.display().to_string();
    let xml = task_xml(spec, user, app_dir);
    if let Err(err) = std::fs::write(&path, utf16_file(&xml)) {
        out.info(format!(
            "could not keep a copy of the task definition in {path_text} ({err})"
        ));
    }
    match scheduler.register(&xml, out) {
        Ok(()) => true,
        Err(SchedulerError::Hung) => {
            out.error(format!(
                "The logon Scheduled Task \"{task_name}\" was not registered, so the {noun} will \
                 not start by itself at logon.\n\n{}, then run this Setup again.",
                hung_message()
            ));
            false
        }
        Err(SchedulerError::Failed(err)) => {
            out.error(format!(
                "Registering the logon Scheduled Task \"{task_name}\" failed ({err:#}). The \
                 {noun} will not start by itself at logon; register it by hand with: \
                 schtasks /Create /TN \"{task_name}\" /XML \"{path_text}\""
            ));
            false
        }
    }
}

/// Remove the task; only a hung Task Scheduler is worth telling the operator about (a missing
/// task is fine).
pub fn unregister(scheduler: &mut Scheduler, out: &mut Output) {
    let task_name = scheduler.task_name();
    if let Err(SchedulerError::Hung) = scheduler.delete(out) {
        out.error(format!(
            "The logon Scheduled Task \"{task_name}\" could not be removed.\n\n{}, then remove it \
             with: schtasks /Delete /F /TN \"{task_name}\"",
            hung_message()
        ));
    }
}

/// Stop the app: end the task, then kill whatever is left of `app_exe` (a copy started from a
/// shortcut). A timeout ending the task is not fatal: the kill stops the process anyway, and the
/// register or remove that follows reports the hung service.
pub fn stop_processes(scheduler: &mut Scheduler, app_exe: &str, out: &mut Output) {
    // A task that isn't running, or isn't there, is already stopped.
    let _ = scheduler.end(out);
    kill(app_exe, out);
}

/// Stop the product: [`stop_processes`] for its app exe, then whatever the app keeps running
/// ([`crate::extras::Extras::also_stop`]): the app first, so it cannot start them again in
/// between.
pub fn stop_app(spec: &InstallerSpec, scheduler: &mut Scheduler, out: &mut Output) {
    let mut programs = spec.programs_to_stop().into_iter();
    if let Some(app_exe) = programs.next() {
        stop_processes(scheduler, app_exe, out);
    }
    for exe in programs {
        kill(exe, out);
    }
}

/// Kill every `exe` process with the processes it started.
#[cfg(windows)]
fn kill(exe: &str, out: &mut Output) {
    match crate::system::processes::kill_tree(exe) {
        Ok(0) => out.info(format!("{exe}: not running")),
        Ok(killed) => out.info(format!("{exe}: stopped ({killed} process(es))")),
        Err(err) => out.info(format!("{err:#}")),
    }
}

#[cfg(not(windows))]
fn kill(exe: &str, out: &mut Output) {
    out.info(format!("{exe}: not Windows, nothing to stop"));
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::spec::sample;

    #[test]
    fn the_task_runs_the_app_directly_for_the_user_with_no_time_limit() {
        let spec = sample();
        let app_dir = Path::new(r"C:\Program Files\Example\SampleApp");
        let xml = task_xml(&spec, r"FLOOR-1\sample & user", app_dir);
        // Joined with `\` on Windows (`/` where the tests may also run).
        let exe = app_dir.join(spec.app_exe).display().to_string();
        assert_eq!(
            xml.matches(r"<UserId>FLOOR-1\sample &amp; user</UserId>")
                .count(),
            2
        );
        assert!(xml.contains("<LogonType>InteractiveToken</LogonType>"));
        // LeastPrivilege, deliberately not HighestAvailable: the app needs no
        // administrator rights, and an account that is an administrator must not run it
        // elevated.
        assert!(xml.contains("<RunLevel>LeastPrivilege</RunLevel>"));
        assert!(!xml.contains("HighestAvailable"));
        assert!(xml.contains("<ExecutionTimeLimit>PT0S</ExecutionTimeLimit>"));
        assert!(xml.contains(&format!("<Command>{exe}</Command>")));
        assert!(!xml.contains("<Arguments>") && !xml.contains("conhost"));
        assert!(xml
            .contains(r"<WorkingDirectory>C:\Program Files\Example\SampleApp</WorkingDirectory>"));
        assert!(xml.contains(
            "<Description>Starts Example Sample App (sample-app.exe) at logon.</Description>"
        ));
        assert!(
            !xml.contains("<?xml"),
            "the declaration goes in the file, with its encoding"
        );
        assert!(xml.ends_with("</Task>\r\n") && !xml.contains("\r\r"));
    }

    /// A product that runs its app through a console host (a console watcher, say, through
    /// `conhost.exe`) has the task run that, with the app's quoted path.
    #[test]
    fn the_task_can_run_the_app_through_a_console_host() {
        let mut spec = sample();
        spec.extras.launch_through = Some("conhost.exe");
        spec.app_name = "Example Sample App";
        let app_dir = Path::new(r"C:\Program Files\Example\Sample & App");
        let xml = task_xml(&spec, r"PC\floor", app_dir);
        let conhost = crate::layout::system_dir().join("conhost.exe");
        assert!(xml.contains(&format!("<Command>{}</Command>", conhost.display())));
        let exe = app_dir.join(spec.app_exe).display().to_string();
        assert!(xml.contains(&format!(
            "<Arguments>\"{}\"</Arguments>",
            exe.replace('&', "&amp;")
        )));
        assert!(xml.contains("<RunLevel>LeastPrivilege</RunLevel>"));
        assert!(xml.contains(
            "<Description>Starts Example Sample App (sample-app.exe) at logon.</Description>"
        ));
        assert!(!xml.contains("\r\r"));
    }

    /// A product with a supervisor has the task start the supervisor, which starts the app.
    #[test]
    fn the_task_runs_the_supervisor_when_there_is_one() {
        let mut spec = sample();
        spec.extras.supervisor = Some("sample-watcher.exe");
        let app_dir = Path::new(r"C:\Program Files\Example\SampleApp");
        let xml = task_xml(&spec, r"PC\floor", app_dir);
        let watcher = app_dir.join("sample-watcher.exe").display().to_string();
        assert!(xml.contains(&format!("<Command>{watcher}</Command>")));
        assert!(!xml.contains("<Arguments>"));
        assert!(xml.contains(
            "<Description>Starts Example Sample App (sample-watcher.exe) at logon.</Description>"
        ));
    }

    #[test]
    fn the_file_is_utf16_with_a_bom_and_a_matching_declaration() {
        let bytes = utf16_file("<Task>\u{e9}</Task>");
        assert_eq!(&bytes[..2], &[0xFF, 0xFE]);
        let units: Vec<u16> = bytes[2..]
            .chunks(2)
            .map(|pair| u16::from_le_bytes([pair[0], pair[1]]))
            .collect();
        let text = String::from_utf16(&units).unwrap();
        assert!(text.starts_with("<?xml version=\"1.0\" encoding=\"UTF-16\"?>\r\n<Task>"));
        assert!(text.ends_with("\u{e9}</Task>"));
    }

    #[test]
    fn the_principal_is_read_back() {
        let xml = r#"<?xml version="1.0" encoding="UTF-16"?>
<Task version="1.4" xmlns="http://schemas.microsoft.com/windows/2004/02/mit/task"><Triggers><LogonTrigger><UserId>PC\trigger</UserId></LogonTrigger></Triggers><Principals><Principal id="Author"><UserId>PC\sample &amp; user</UserId><LogonType>InteractiveToken</LogonType></Principal></Principals></Task>"#;
        assert_eq!(principal(xml).as_deref(), Some(r"PC\sample & user"));
        let ours = task_xml(&sample(), r"PC\floor", Path::new(r"C:\app"));
        assert_eq!(principal(&ours).as_deref(), Some(r"PC\floor"));
        assert_eq!(principal("<Task><Principals></Principals></Task>"), None);
        assert_eq!(
            principal("<Principals><UserId> </UserId></Principals>"),
            None
        );
    }

    #[test]
    fn the_definition_sits_in_the_install_dir() {
        assert_eq!(
            xml_path(sample().task_name, Path::new(r"C:\app")),
            Path::new(r"C:\app").join("Example Sample App.task.xml")
        );
    }

    #[test]
    fn a_hung_scheduler_is_not_asked_again() {
        let mut scheduler = Scheduler {
            task_name: "Example Sample App",
            timeout: SCHEDULER_TIMEOUT,
            hung: true,
        };
        let mut out = Output::stdout();
        assert!(matches!(
            scheduler.start(&mut out),
            Err(SchedulerError::Hung)
        ));
        assert!(matches!(scheduler.end(&mut out), Err(SchedulerError::Hung)));
        assert!(scheduler.hung());
        assert!(hung_message().contains("shutdown /r /f /t 0"));
    }

    #[test]
    fn a_call_that_does_not_answer_marks_the_scheduler_hung() {
        let mut scheduler = Scheduler {
            task_name: "Example Sample App",
            timeout: Duration::from_millis(20),
            hung: false,
        };
        let mut out = Output::stdout();
        // The call blocks until the test releases it, after the limit has passed.
        let (release, blocked) = std::sync::mpsc::channel::<()>();
        let answer = scheduler.call("run", &mut out, move || {
            let _ = blocked.recv();
            Ok(())
        });
        assert!(matches!(answer, Err(SchedulerError::Hung)));
        assert!(scheduler.hung());
        drop(release);
        let failed =
            Scheduler::new("Example Sample App").call("run", &mut out, || -> anyhow::Result<()> {
                anyhow::bail!("there is no task")
            });
        assert!(matches!(failed, Err(SchedulerError::Failed(_))));
    }
}
