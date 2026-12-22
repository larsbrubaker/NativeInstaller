//! What a run of the setup exe is, and the silent paths: an install when the exe carries a
//! payload, an uninstall when it is `uninstall.exe` (or `/UNINSTALL`), the unattended update's
//! helper when the installed `uninstall.exe` gets `/APPLYUPDATE` ([`crate::apply_update`]), and an
//! error for a bare stub. A run without `/SILENT` hands over to the wizard ([`crate::wizard`]).

use std::fs::File;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::Context;

use ni_payload::Located;

use crate::args::{Args, Switches, DESKTOP_ICON};
use crate::install::{self, Job, Record};
use crate::layout;
use crate::log::Log;
use crate::output::Output;
use crate::platform::{Host, Platform};
use crate::spec::InstallerSpec;
use crate::system::{self, InstalledEntry};
use crate::{apply_update, uninstall, wizard, COULD_NOT_START, FAILED, OK};

/// What an install run knows before it starts.
pub struct InstallRun {
    pub spec: Arc<InstallerSpec>,
    pub exe: PathBuf,
    pub located: Located,
    /// The install dir: `/DIR=`, else the installed version's, else the default.
    pub dir: PathBuf,
    pub previous: Option<InstalledEntry>,
    /// The product's own switches ([`crate::extras::Extras::switches`]).
    pub switches: Switches,
    pub log: Log,
}

/// What an uninstall run knows before it starts.
pub struct UninstallRun {
    pub spec: Arc<InstallerSpec>,
    pub dir: PathBuf,
    pub version: Option<String>,
    pub log: Log,
}

/// Run Setup for the product `spec` describes, with `args`; the exit code.
pub fn run(spec: InstallerSpec, mut args: Args) -> u8 {
    args.claim(spec.extras.switches);
    let spec = Arc::new(spec);
    let exe = match std::env::current_exe() {
        Ok(exe) => exe,
        Err(err) => {
            return fail(
                &spec,
                &args,
                None,
                &format!("Setup cannot find itself: {err}"),
            )
        }
    };
    if args.apply_update {
        return apply_update_main(spec, &args, &exe);
    }
    let located = match File::open(&exe)
        .map_err(anyhow::Error::from)
        .and_then(|mut file| ni_payload::locate(&mut file, &spec.payload_magic))
    {
        Ok(located) => located,
        Err(err) => return fail(&spec, &args, None, &format!("{err:#}")),
    };
    // Uninstalling is asked for by name: `/UNINSTALL`, or running as `uninstall.exe` (what Apps
    // & Features runs). Anything else without a payload is a bare build of this program, which
    // must never treat the folder it sits in as an install to remove.
    let is_uninstaller = exe
        .file_name()
        .is_some_and(|name| name.eq_ignore_ascii_case(layout::UNINSTALLER));
    match located {
        Some(located) if !args.uninstall => install_main(spec, args, exe, located),
        _ if args.uninstall || is_uninstaller => uninstall_main(spec, args, exe),
        _ => fail(
            &spec,
            &args,
            None,
            "This is the setup program without the files it installs. Build the installer with \
             `cargo xtask installer`.",
        ),
    }
}

/// Report a failure to start, in a message box unless silent, and return [`COULD_NOT_START`].
fn fail(spec: &InstallerSpec, args: &Args, log: Option<&Log>, text: &str) -> u8 {
    if let Some(log) = log {
        log.output(None).error(text);
    }
    if !args.silent {
        let text = match log {
            Some(log) => format!("{text}\n\nThe log is {}", log.path().display()),
            None => text.to_owned(),
        };
        system::message(&format!("{} Setup", spec.app_name), &text, true);
    }
    COULD_NOT_START
}

fn log_start(spec: &InstallerSpec, log: &Log, args: &Args, what: &str) {
    let mut out = log.output(None);
    out.info(format!("{} {what} {}", spec.app_name, spec.version));
    out.info(format!(
        "command line: {}",
        std::env::args().skip(1).collect::<Vec<_>>().join(" ")
    ));
    if !args.unknown.is_empty() {
        out.info(format!(
            "not understood, ignored: {}",
            args.unknown.join(" ")
        ));
    }
}

fn install_main(spec: Arc<InstallerSpec>, args: Args, exe: PathBuf, located: Located) -> u8 {
    let log = Log::open(args.log.clone(), spec.log_name(), "setup");
    log_start(&spec, &log, &args, "setup");
    if !system::is_elevated() {
        return fail(
            &spec,
            &args,
            Some(&log),
            "Setup needs administrator rights: run it as administrator.",
        );
    }
    if let Some(problem) = spec.extras.problem() {
        return fail(&spec, &args, Some(&log), problem);
    }
    if let Some(problem) = switches_problem(&spec, &args.switches) {
        return fail(&spec, &args, Some(&log), &problem);
    }
    let previous = system::read_entry(&spec.uninstall_key());
    let dir = args
        .dir
        .clone()
        .or_else(|| previous.as_ref().and_then(|p| p.location.clone()))
        .unwrap_or_else(|| spec.default_dir());
    let run = InstallRun {
        spec,
        exe,
        located,
        dir,
        previous,
        switches: args.switches.clone(),
        log,
    };
    if args.silent {
        silent_install(&args, &run)
    } else {
        wizard::install(run)
    }
}

/// Why the product's own switches stop Setup before it changes anything (a `/CONFIG=` file that
/// does not exist, say), from its check ([`crate::extras::Extras::check_switches`]).
fn switches_problem(spec: &InstallerSpec, switches: &Switches) -> Option<String> {
    let check = spec.extras.check_switches.as_ref()?;
    check(switches).err()
}

/// `DOMAIN\user` signed in to this desktop: the app's account on a fresh install. `None` when no
/// one is (Setup run as SYSTEM by a remote-management tool): never this process's own account,
/// which may be an administrator who only approved the elevation.
pub fn task_user() -> Option<String> {
    system::interactive_user()
}

fn silent_install(args: &Args, run: &InstallRun) -> u8 {
    let job = Job {
        dir: run.dir.clone(),
        data_dir: run.spec.data_dir.clone(),
        desktop_icon: args.task(DESKTOP_ICON),
        console_user: task_user(),
        switches: run.switches.clone(),
        choices: None,
        restart_app: args.restart_app,
    };
    let setup = install::Setup {
        spec: &run.spec,
        exe: &run.exe,
        located: &run.located,
    };
    match install_quietly(&setup, &job, Host::new(Arc::clone(&run.spec)), &run.log) {
        Ok(_) => OK,
        Err(_) => FAILED,
    }
}

/// Install with no window; the log says how it went. Whether every step went well, or why it
/// failed.
pub(crate) fn install_quietly(
    setup: &install::Setup,
    job: &Job,
    mut host: Host,
    log: &Log,
) -> Result<bool, String> {
    let mut out = log.output(None);
    match install::install(setup, job, &mut host, &mut out, &mut |_, _| {}) {
        Ok(installed) => {
            if installed.needs_attention {
                out.info(format!(
                    "installed, but a {} step failed (see above)",
                    setup.spec.wording.noun
                ));
            }
            Ok(!installed.needs_attention)
        }
        Err(err) => {
            out.error(format!("Setup failed: {err:#}"));
            Err(format!("{err:#}"))
        }
    }
}

/// Uninstall with no window; the log says how it went.
pub(crate) fn uninstall_quietly(
    spec: &Arc<InstallerSpec>,
    dir: &Path,
    log: &Log,
) -> Result<(), String> {
    let mut out = log.output(None);
    let mut host = Host::new(Arc::clone(spec));
    uninstall::uninstall(spec, dir, &mut host, &mut out, &mut |_, _| {}).map_err(|err| {
        out.error(format!("Uninstall failed: {err:#}"));
        format!("{err:#}")
    })
}

fn uninstall_main(spec: Arc<InstallerSpec>, args: Args, exe: PathBuf) -> u8 {
    let dir = args
        .uninstall_dir
        .clone()
        .or_else(|| exe.parent().map(Path::to_path_buf))
        .unwrap_or_default();
    if !looks_installed(&dir) {
        return fail(
            &spec,
            &args,
            None,
            &format!(
                "This is the {} uninstaller, and {} holds no installation to remove.",
                spec.app_name,
                dir.display()
            ),
        );
    }
    // Run from inside the install dir, it could not delete that dir (or itself): hand over to a
    // copy in %TEMP% and let it wait for us.
    if args.uninstall_dir.is_none() {
        return match relaunch_from_temp(&spec, &exe, &dir, &args) {
            Ok(()) => OK,
            Err(err) => fail(
                &spec,
                &args,
                None,
                &format!("Could not start the uninstaller: {err:#}"),
            ),
        };
    }
    if let Some(pid) = args.wait_pid {
        system::wait_for_exit(pid, Duration::from_secs(30));
    }
    let log = Log::open(args.log.clone(), spec.log_name(), "uninstall");
    log_start(&spec, &log, &args, "uninstall");
    // This copy, then its scratch folder, go at the next restart; Windows won't delete a running
    // exe. Only a folder of ours: this copy's own name says it is one.
    let _ = system::at_restart(&exe, None);
    let scratch_prefix = spec.scratch_prefix();
    if let Some(scratch) = exe.parent().filter(|dir| {
        dir.file_name()
            .is_some_and(|name| name.to_string_lossy().starts_with(&scratch_prefix))
    }) {
        let _ = system::at_restart(scratch, None);
    }
    if !system::is_elevated() {
        return fail(
            &spec,
            &args,
            Some(&log),
            "Uninstalling needs administrator rights.",
        );
    }
    let version = Record::read(&dir)
        .map(|r| r.version)
        .filter(|v| !v.is_empty());
    let run = UninstallRun {
        spec,
        dir,
        version,
        log,
    };
    if args.silent {
        match uninstall_quietly(&run.spec, &run.dir, &run.log) {
            Ok(()) => OK,
            Err(_) => FAILED,
        }
    } else {
        wizard::uninstall(run)
    }
}

/// The unattended update's helper: the installed uninstaller, run as SYSTEM by the update task.
/// Never a window or a message box (there is no desktop to show one on); the log and the result
/// it records say what happened. 0 when the update installed, else [`FAILED`] (or
/// [`COULD_NOT_START`] before it could record anything).
///
/// Everything the run writes goes into a new folder only SYSTEM and the Administrators may touch
/// (its log, Setup's log, the copy it runs): SYSTEM's `%TEMP%` lets every account make files, so
/// a fixed name there could be a link planted for SYSTEM to write through.
fn apply_update_main(spec: Arc<InstallerSpec>, args: &Args, exe: &Path) -> u8 {
    let started = Instant::now();
    let Some(dir) = exe.parent().filter(|dir| looks_installed(dir)) else {
        return fail(
            &spec,
            args,
            None,
            &format!(
                "{} is not an installed {} uninstaller, so it installs no update.",
                exe.display(),
                spec.app_name
            ),
        );
    };
    if !system::is_elevated() {
        return fail(
            &spec,
            args,
            None,
            "Installing an update needs administrator rights: the update task runs it as SYSTEM.",
        );
    }
    let mut host = Host::new(Arc::clone(&spec));
    let work = host
        .scratch_dir(&spec.update_prefix())
        .map_err(|err| format!("can't make a folder to work in ({err:#})"));
    let log = work
        .as_ref()
        .ok()
        .map(|work| Log::create_new(work.join(apply_update::LOG)));
    let mut out = match &log {
        Some(log) => {
            log_start(&spec, log, args, "update");
            log.output(None)
        }
        None => Output::stdout(),
    };
    let helper = apply_update::Helper {
        spec: &spec,
        app_dir: dir,
        work: work.as_deref().map_err(String::clone),
        deadline: started + apply_update::PRE_SETUP_LIMIT,
    };
    let result = apply_update::apply(&helper, &mut host, &mut out);
    if result.installed {
        OK
    } else {
        FAILED
    }
}

/// `dir` is an install dir this installer made: it has the uninstaller's record, which every
/// install writes next to `uninstall.exe`.
fn looks_installed(dir: &Path) -> bool {
    dir.join(layout::RECORD).exists()
}

/// Copy the uninstaller into a new, unguessably named folder under `%TEMP%` that only SYSTEM and
/// the Administrators may touch, and run it from there. A fixed name, or a folder others could
/// write to, would let another account swap the exe (or a DLL beside it) before it runs elevated.
fn relaunch_from_temp(
    spec: &InstallerSpec,
    exe: &Path,
    dir: &Path,
    args: &Args,
) -> anyhow::Result<()> {
    let scratch =
        std::env::temp_dir().join(format!("{}{}", spec.scratch_prefix(), uuid::Uuid::new_v4()));
    std::fs::create_dir(&scratch).with_context(|| format!("creating {}", scratch.display()))?;
    if let Err(err) = system::secure_admin_only(&scratch) {
        let _ = std::fs::remove_dir(&scratch);
        return Err(err);
    }
    let copy = scratch.join(layout::UNINSTALLER);
    // Made new, so nothing that appeared in the folder is written through or run.
    let mut to = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&copy)
        .with_context(|| format!("creating {}", copy.display()))?;
    std::io::copy(&mut std::fs::File::open(exe)?, &mut to)?;
    to.sync_all()?;
    drop(to);
    let mut command = std::process::Command::new(&copy);
    command
        .arg("/UNINSTALL")
        .arg(format!("/UNINSTALLDIR={}", dir.display()))
        .arg(format!("/WAITPID={}", std::process::id()));
    if args.silent {
        command.arg("/SILENT");
    }
    if let Some(log) = &args.log {
        command.arg(format!("/LOG={}", log.display()));
    }
    command.spawn()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::spec::sample;

    /// A product's check of its switches stops Setup with its reason; without one, nothing does.
    #[test]
    fn a_products_check_of_its_switches_stops_setup_with_its_reason() {
        let mut spec = sample();
        let given = Switches::default().with("CONFIG", r"C:\missing.toml");
        assert_eq!(switches_problem(&spec, &given), None);
        spec.extras.check_switches = Some(Box::new(|switches| match switches.path("CONFIG") {
            Some(path) if !path.exists() => Err(format!(
                "The /CONFIG= file does not exist: {}",
                path.display()
            )),
            _ => Ok(()),
        }));
        assert_eq!(
            switches_problem(&spec, &given).as_deref(),
            Some(r"The /CONFIG= file does not exist: C:\missing.toml")
        );
        assert_eq!(switches_problem(&spec, &Switches::default()), None);
    }
}
