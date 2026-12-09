//! The update task, for a product with unattended updates ([`crate::extras::Extras::update`]): a
//! Scheduled Task that runs the installed uninstaller as `uninstall.exe /APPLYUPDATE` (the helper,
//! [`crate::apply_update`]) as SYSTEM when the app's account asks Task Scheduler to run it
//! (`schtasks /Run /TN "<name>"`). Setup registers it for the app's account on every install and
//! upgrade, next to the logon task ([`crate::logon_task`], whose time-limited [`Scheduler`] it
//! uses); the uninstaller removes it.
//!
//! What keeps it from being a way in for that account:
//! - it runs only when asked (no trigger), one at a time, for at most an hour;
//! - its action is a fixed command line, and running a task passes it nothing;
//! - the program it runs is one only administrators can change ([`install_step`]): Setup makes
//!   the install folder admin-only before any file goes in (owned by the Administrators; full
//!   control for SYSTEM, the Administrators and TrustedInstaller; read and run for Users;
//!   nothing passed down from above, so `/DIR=C:\SampleApp` is as safe as Program Files), then
//!   checks the uninstaller, the folder and every folder above it against
//!   [`crate::admin_only`]'s rule. Where that fails, the task is not registered (one an earlier
//!   install left is removed) and the operator is told. A product cannot also open the folder
//!   to every user (`writable_dirs`: [`crate::extras::Extras::problem`]);
//! - its security descriptor ([`security_descriptor`]) lets SYSTEM and the Administrators do
//!   anything with it and the app's account only read and run it, so that account can change
//!   neither what it runs nor as whom.

use std::path::Path;

use crate::apply_update::SWITCH;
use crate::extras::Extras;
use crate::layout::UNINSTALLER;
use crate::logon_task::{hung_message, xml_escape, Scheduler, SchedulerError};
use crate::output::Output;
use crate::platform::Platform;
use crate::spec::InstallerSpec;

/// The task's time limit: Setup gets [`crate::apply_update::SETUP_LIMIT`] of it, and the helper
/// the rest to record the result.
pub const TIME_LIMIT: &str = "PT1H";

/// LocalSystem's SID, the task's principal.
const SYSTEM: &str = "S-1-5-18";

/// A SID in string form and nothing else (`S-1-5-21-…`: digits and dashes), so it can go into
/// the security descriptor's text without adding an entry of its own.
pub fn is_plain_sid(sid: &str) -> bool {
    sid.len() <= 184
        && sid.strip_prefix("S-1-").is_some_and(|rest| {
            rest.split('-')
                .all(|part| !part.is_empty() && part.bytes().all(|byte| byte.is_ascii_digit()))
        })
}

/// The task's security descriptor (SDDL), as Windows' own on-demand tasks grant a run: full
/// control (`FA`) for the Administrators and SYSTEM, read and run (`FRFX`) for the app's account
/// `sid` and no one else. `None` for a `sid` that is not a plain SID.
pub fn security_descriptor(sid: &str) -> Option<String> {
    is_plain_sid(sid).then(|| format!("D:(A;;FA;;;BA)(A;;FA;;;SY)(A;;FRFX;;;{sid})"))
}

/// The task definition: the helper in `app_dir`, as SYSTEM, when asked, for at most an hour,
/// runnable by the account `sid`. `None` for a `sid` that is not a plain SID.
pub fn task_xml(spec: &InstallerSpec, app_dir: &Path, sid: &str) -> Option<String> {
    let sddl = security_descriptor(sid)?;
    let command = xml_escape(&app_dir.join(UNINSTALLER).display().to_string());
    let work_dir = xml_escape(&app_dir.display().to_string());
    let description = xml_escape(&format!(
        "Installs the {} update its app downloaded, when the app asks ({UNINSTALLER} {SWITCH}, \
         as SYSTEM).",
        spec.publisher_and_name()
    ));
    Some(
        format!(
            r#"<Task version="1.4" xmlns="http://schemas.microsoft.com/windows/2004/02/mit/task">
  <RegistrationInfo>
    <Description>{description}</Description>
    <SecurityDescriptor>{sddl}</SecurityDescriptor>
  </RegistrationInfo>
  <Principals>
    <Principal id="Author">
      <UserId>{SYSTEM}</UserId>
      <RunLevel>HighestAvailable</RunLevel>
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
    <ExecutionTimeLimit>{TIME_LIMIT}</ExecutionTimeLimit>
    <Priority>7</Priority>
  </Settings>
  <Actions Context="Author">
    <Exec>
      <Command>{command}</Command>
      <Arguments>{SWITCH}</Arguments>
      <WorkingDirectory>{work_dir}</WorkingDirectory>
    </Exec>
  </Actions>
</Task>
"#
        )
        .replace('\n', "\r\n"),
    )
}

/// The update task's [`Scheduler`], for a product that has one.
pub fn scheduler(extras: &Extras) -> Option<Scheduler> {
    extras
        .update
        .as_ref()
        .map(|task| Scheduler::new(task.task_name))
}

/// Register (or replace) the task for the app in `app_dir` and its account `sid`. A failure is
/// reported to the operator: the app then installs updates only through Setup run by hand.
pub fn register(
    spec: &InstallerSpec,
    app_dir: &Path,
    sid: &str,
    scheduler: &mut Scheduler,
    out: &mut Output,
) -> bool {
    let (task_name, noun) = (scheduler.task_name(), spec.wording.noun);
    let cannot = format!("so the {noun} cannot install updates by itself");
    let Some(xml) = task_xml(spec, app_dir, sid) else {
        out.error(format!(
            "The update Scheduled Task \"{task_name}\" was not registered, {cannot}: Setup has \
             no Windows account SID for the {noun} ({sid}). Run Setup again."
        ));
        return false;
    };
    match scheduler.register_system(&xml, out) {
        Ok(()) => true,
        Err(SchedulerError::Hung) => {
            out.error(format!(
                "The update Scheduled Task \"{task_name}\" was not registered, {cannot}.\n\n{}, \
                 then run this Setup again.",
                hung_message()
            ));
            false
        }
        Err(SchedulerError::Failed(err)) => {
            out.error(format!(
                "Registering the update Scheduled Task \"{task_name}\" failed ({err:#}), \
                 {cannot}. Run this Setup again."
            ));
            false
        }
    }
}

/// Setup's step for the update task, once the app's account (`sid`) is known: registered only for
/// an install folder `dir` only administrators can change, which Setup tried to make so before
/// any file went in (`secured`). Otherwise any task an earlier install left is removed and the
/// operator is told why. `false` when there is no task now (reported on `out`).
pub fn install_step(
    spec: &InstallerSpec,
    dir: &Path,
    sid: &str,
    secured: anyhow::Result<()>,
    platform: &mut dyn Platform,
    out: &mut Output,
) -> bool {
    let admin_only = match spec.extras.problem() {
        Some(problem) => Err(anyhow::anyhow!(problem)),
        None => secured.and_then(|()| platform.check_admin_only(dir)),
    };
    match admin_only {
        Ok(()) => platform.register_update_task(dir, sid, out),
        Err(err) => {
            platform.remove_update_task(out);
            let noun = spec.wording.noun;
            out.error(format!(
                "The update Scheduled Task was not registered, so the {noun} cannot install                  updates by itself: it would run a program as SYSTEM from {}, which accounts                  other than the Administrators could change ({err:#}). Install into a folder                  only administrators can change (the default, under Program Files, is), then run                  Setup again.",
                dir.display()
            ));
            false
        }
    }
}

/// Remove the task; as for the logon task, only a hung Task Scheduler is worth telling the
/// operator about.
pub fn unregister(scheduler: &mut Scheduler, out: &mut Output) {
    let task_name = scheduler.task_name();
    if let Err(SchedulerError::Hung) = scheduler.delete(out) {
        out.error(format!(
            "The update Scheduled Task \"{task_name}\" could not be removed.\n\n{}, then remove \
             it with: schtasks /Delete /F /TN \"{task_name}\"",
            hung_message()
        ));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::spec::sample;

    const SID: &str = "S-1-5-21-1004336348-1177238915-682003330-1001";

    #[test]
    fn the_task_runs_the_helper_as_system_when_asked_for_at_most_an_hour() {
        let spec = sample();
        let app_dir = Path::new(r"C:\Program Files\Example\Sample & App");
        let xml = task_xml(&spec, app_dir, SID).expect("a plain SID");
        let uninstaller = app_dir.join("uninstall.exe").display().to_string();
        assert!(xml.contains(&format!(
            "<Command>{}</Command>",
            uninstaller.replace('&', "&amp;")
        )));
        assert!(xml.contains("<Arguments>/APPLYUPDATE</Arguments>"));
        assert!(xml.contains("<UserId>S-1-5-18</UserId>"));
        assert!(xml.contains("<RunLevel>HighestAvailable</RunLevel>"));
        assert!(
            !xml.contains("<Triggers>") && !xml.contains("Trigger"),
            "only when asked"
        );
        assert!(!xml.contains("<LogonType>"), "SYSTEM needs no logon");
        assert!(xml.contains("<ExecutionTimeLimit>PT1H</ExecutionTimeLimit>"));
        assert!(xml.contains("<MultipleInstancesPolicy>IgnoreNew</MultipleInstancesPolicy>"));
        assert!(xml.contains("<AllowStartOnDemand>true</AllowStartOnDemand>"));
        assert!(xml.contains(&format!(
            "<SecurityDescriptor>D:(A;;FA;;;BA)(A;;FA;;;SY)(A;;FRFX;;;{SID})</SecurityDescriptor>"
        )));
        assert!(xml.contains(
            "<Description>Installs the Example Sample App update its app downloaded, when \
             the app asks (uninstall.exe /APPLYUPDATE, as SYSTEM).</Description>"
        ));
        assert!(xml.ends_with("</Task>\r\n") && !xml.contains("\r\r"));
    }

    /// The account's SID goes into the descriptor's text, so only a plain one: anything else could
    /// grant itself (or Everyone) more than read and run.
    #[test]
    fn only_a_plain_sid_is_granted_the_run() {
        // An Entra ID (Azure AD) account's SID has its own authority, 12.
        let entra = "S-1-12-1-1178624436-1307388866-1133325453-906326994";
        assert!(is_plain_sid(SID) && is_plain_sid("S-1-5-18") && is_plain_sid(entra));
        for bad in [
            "",
            "S-1-",
            "S-1-5-",
            "S-1-5--21",
            r"PC\floor",
            "S-1-5-21-1)(A;;FA;;;WD",
            "S-1-5-21-1(A;;FA;;;WD)",
            "s-1-5-21-1",
            "S-1-5-21-1 ",
        ] {
            assert!(!is_plain_sid(bad), "{bad:?}");
            assert_eq!(security_descriptor(bad), None, "{bad:?}");
            assert_eq!(task_xml(&sample(), Path::new(r"C:\app"), bad), None);
        }
    }

    #[test]
    fn a_product_without_unattended_updates_has_no_update_task() {
        assert!(scheduler(&Extras::default()).is_none());
    }

    #[test]
    fn a_task_with_no_sid_to_grant_is_not_registered_and_says_so() {
        let lines = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let seen = std::sync::Arc::clone(&lines);
        let mut out = Output::with_sink(move |line| seen.lock().unwrap().push(line.to_owned()));
        let mut scheduler = Scheduler::new("Example Sample App Update");
        assert!(!register(
            &sample(),
            Path::new(r"C:\app"),
            r"PC\floor",
            &mut scheduler,
            &mut out
        ));
        let lines = lines.lock().unwrap().clone();
        assert_eq!(lines.len(), 1, "{lines:?}");
        assert!(
            lines[0].starts_with(
                "ERROR: The update Scheduled Task \"Example Sample App Update\" was not \
                 registered, so the sample cannot install updates by itself"
            ),
            "{lines:?}"
        );
    }
}
