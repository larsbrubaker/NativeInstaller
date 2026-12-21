//! Installing (or upgrading) the product: the steps between the welcome page (or the product's
//! own pages) and the finish page, the same for a wizard run ([`crate::wizard`]) and a silent one.
//! The files go in through [`crate::staged`]; everything outside the install dir and the data
//! dir's files goes through [`Platform`]. Tests are in `install_tests.rs`.
//!
//! Besides the program files, an install:
//! - makes the product's data folder ([`InstallerSpec::data_dir`], under `%ProgramData%`), when
//!   it has one, and lets only SYSTEM, the Administrators and the app's account into it
//!   (an app that seals a secret there with machine-scope DPAPI relies on that: any account
//!   that can read the secret can unseal it);
//! - records the app's account and runs the product's own step ([`InstallerSpec::post_install`]:
//!   writing its first `config.toml`, say);
//! - registers the logon task that starts the app for that account (unless the product is a
//!   desktop app without one, [`crate::extras::Extras::no_logon_task`]), and, for a product with
//!   unattended updates, the update task that account may run ([`crate::update_task`]);
//! - registers the product's file types ([`crate::extras::Extras::file_types`]) and its Explorer
//!   thumbnail handler ([`crate::extras::Extras::thumbnail_handler`]), then tells Explorer once.
//!
//! An upgrade stops the app first. A failed one starts it again; a successful one does too when
//! asked to (`/RESTARTAPPLICATIONS`, [`Job::restart_app`]: the unattended update's helper does).
//!
//! The install dir under Program Files stays read-only for users (the app never writes beside its
//! exe) unless the product names folders there its app writes in
//! ([`crate::extras::Extras::writable_dirs`]). The product's other optional steps (its
//! prerequisites, another installer's leftovers, its icons) are described in [`crate::extras`].

use std::fs::File;
use std::path::{Path, PathBuf};

use anyhow::Context;
use ni_payload::Located;
use serde::{Deserialize, Serialize};

use crate::args::Switches;
use crate::extras::Choices;
use crate::layout;
use crate::output::Output;
use crate::platform::Platform;
use crate::prerequisites::{self, Unpacked};
use crate::spec::{InstallerSpec, Installing};
use crate::staged::{remove_file, Removed, Staged};
use crate::system::{Folder, Shortcut, UninstallEntry};
use crate::update_task;

/// What the operator (or the command line) chose, and who the app runs as.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Job {
    pub dir: PathBuf,
    /// The product's data folder ([`InstallerSpec::data_dir`]).
    pub data_dir: Option<PathBuf>,
    pub desktop_icon: bool,
    /// `DOMAIN\user` signed in to the desktop Setup runs on, `None` when there is none (Setup
    /// run as SYSTEM by a remote-management tool). On a fresh install the app runs as this
    /// account; an upgrade keeps the account Setup recorded.
    pub console_user: Option<String>,
    /// The product's own switches from the command line, for its step.
    pub switches: Switches,
    /// What the product's wizard pages chose, for its step; `None` on a silent install.
    pub choices: Option<Choices>,
    /// Start the app again after an install that stopped it, as a failed one always does
    /// (`/RESTARTAPPLICATIONS`). The wizard asks its operator instead.
    pub restart_app: bool,
}

/// The product, the setup exe and its payload.
pub struct Setup<'a> {
    pub spec: &'a InstallerSpec,
    pub exe: &'a Path,
    pub located: &'a Located,
}

/// What the uninstaller removes, written next to it.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Record {
    pub version: String,
    /// Installed files, relative to the install dir.
    pub files: Vec<String>,
    pub shortcuts: Vec<PathBuf>,
    /// The Start-menu folder the shortcuts are in, removed when empty.
    pub start_menu: Option<PathBuf>,
}

impl Record {
    pub fn path(dir: &Path) -> PathBuf {
        dir.join(layout::RECORD)
    }

    pub fn read(dir: &Path) -> Option<Self> {
        let text = std::fs::read_to_string(Self::path(dir)).ok()?;
        serde_json::from_str(&text).ok()
    }

    pub(crate) fn write(&self, dir: &Path) -> anyhow::Result<()> {
        std::fs::write(Self::path(dir), serde_json::to_string_pretty(self)?)
            .with_context(|| format!("writing {}", Self::path(dir).display()))
    }
}

/// How it went, beyond the hard failures [`install`] returns as `Err`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Installed {
    /// An account step failed (the data folder, the product's own step, the logon task): the
    /// program is installed but needs attention, which `out` has reported.
    pub needs_attention: bool,
}

/// The step the progress bar is on.
pub type Progress<'a> = dyn FnMut(f64, &str) + 'a;

/// Install the payload into `job.dir`. `progress` gets the fraction done (0 to 1) and what is
/// happening.
pub fn install(
    setup: &Setup,
    job: &Job,
    platform: &mut dyn Platform,
    out: &mut Output,
    progress: &mut Progress,
) -> anyhow::Result<Installed> {
    let spec = setup.spec;
    let manifest = &setup.located.manifest;
    out.info(format!(
        "installing {} {} into {}",
        spec.app_name,
        manifest.app_version,
        job.dir.display()
    ));

    progress(0.0, "Checking the setup file");
    let mut exe =
        File::open(setup.exe).with_context(|| format!("opening {}", setup.exe.display()))?;
    ni_payload::verify(&mut exe, setup.located)?;

    progress(0.15, &format!("{} {}", spec.stopping(), spec.app_name));
    let was_running = platform.stop_app(out);
    let installed = install_stopped(setup, &mut exe, job, platform, out, progress);
    if was_running {
        let the_app = spec.the_app();
        match &installed {
            // A failed upgrade leaves the old version (or the new one) in place: start it again
            // rather than leave the PC without the app until the next logon.
            Err(_) => {
                out.info(format!(
                    "the install did not finish; starting {the_app} again"
                ));
                platform.start_app(&job.dir, out);
            }
            Ok(_) if job.restart_app => {
                out.info(format!("starting {the_app} again"));
                platform.start_app(&job.dir, out);
            }
            Ok(_) => {}
        }
    }
    installed
}

/// The install from the files on, once the app is stopped.
fn install_stopped(
    setup: &Setup,
    exe: &mut File,
    job: &Job,
    platform: &mut dyn Platform,
    out: &mut Output,
    progress: &mut Progress,
) -> anyhow::Result<Installed> {
    let spec = setup.spec;
    let manifest = &setup.located.manifest;
    progress(0.2, "Copying files");
    std::fs::create_dir_all(&job.dir).with_context(|| format!("creating {}", job.dir.display()))?;
    // Before any file goes in, so none of them was ever another account's to change: the update
    // task runs the uninstaller from here as SYSTEM.
    let secured = spec
        .extras
        .update
        .as_ref()
        .map(|_| platform.secure_install_dir(&job.dir));
    let total: u64 = manifest.files.iter().map(|f| f.size).sum::<u64>().max(1);
    let mut done = 0u64;
    let mut staged = Staged::default();
    let mut unpacked = Unpacked::default();
    let extracted = ni_payload::extract(exe, setup.located, |entry, file| {
        let target = if prerequisites::carries(spec, &entry.path) {
            unpacked.add(spec, entry, platform)?
        } else {
            staged.add(&entry.target(&job.dir)?)
        };
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let mut to =
            File::create(&target).with_context(|| format!("writing {}", target.display()))?;
        std::io::copy(file, &mut to)?;
        to.sync_all()?;
        done += entry.size;
        progress(0.2 + 0.4 * done as f64 / total as f64, "Copying files");
        Ok(())
    });
    let uninstaller = job.dir.join(layout::UNINSTALLER);
    let extracted = extracted.and_then(|()| write_stub(setup, &staged.add(&uninstaller)));
    if let Err(err) = extracted {
        staged.discard();
        unpacked.discard();
        return Err(err.context("nothing was changed"));
    }
    progress(0.6, "Replacing the old version");
    if let Err(err) = staged.swap() {
        unpacked.discard();
        return Err(err.context("the old version was put back"));
    }
    staged.clean_up(platform, out);

    let previous = Record::read(&job.dir);
    let mut record = Record {
        version: manifest.app_version.clone(),
        files: manifest
            .files
            .iter()
            .filter(|f| !prerequisites::carries(spec, &f.path))
            .map(|f| f.path.clone())
            .chain([layout::UNINSTALLER.to_owned()])
            .collect(),
        ..Record::default()
    };
    if let Some(previous) = &previous {
        remove_obsolete(&job.dir, previous, &record, platform, out);
    }
    remove_left_behind(spec, &job.dir, out);
    crate::previous::remove_obsolete_dirs(spec, &job.dir, &record.files, out);
    crate::previous::take_over(spec, platform, out);
    open_writable_dirs(spec, &job.dir, platform, out);
    if !unpacked.is_empty() {
        progress(0.65, "Installing prerequisites");
        unpacked.run(&spec.extras, platform, out);
    }
    unpacked.discard();

    let step = Installing {
        app_dir: &job.dir,
        data_dir: job.data_dir.as_deref(),
        version: &manifest.app_version,
        switches: &job.switches,
        choices: job.choices.as_ref(),
    };
    let (task_user, ok) = account_steps(spec, job, &step, platform, out, progress);
    let mut needs_attention = !ok;

    progress(0.8, "Adding the shortcuts");
    add_shortcuts(spec, job, &mut record, platform, out);
    if let Some(previous) = &previous {
        remove_moved_shortcuts(spec, previous, &record, platform, out);
    }
    record.write(&job.dir)?;
    let size_kb = record
        .files
        .iter()
        .filter_map(|f| std::fs::metadata(job.dir.join(f)).ok())
        .map(|m| m.len())
        .sum::<u64>()
        / 1024;
    let entry = UninstallEntry {
        display_name: format!("{} {}", spec.app_name, manifest.app_version),
        version: manifest.app_version.clone(),
        publisher: spec.publisher,
        location: job.dir.clone(),
        // The uninstaller carries the setup's icon, which is the product's own; the app exe may
        // have none.
        icon: spec
            .extras
            .entry_icon
            .map_or_else(|| uninstaller.clone(), |icon| job.dir.join(icon)),
        uninstaller,
        install_date: chrono::Local::now().format("%Y%m%d").to_string(),
        size_kb: u32::try_from(size_kb).unwrap_or(u32::MAX),
    };
    if let Err(err) = platform.write_entry(&entry) {
        out.error(format!(
            "Could not add {} to Apps & Features: {err:#}. Uninstall it with {}",
            spec.app_name,
            entry.uninstaller.display()
        ));
    }

    let file_types = spec.extras.file_types;
    if !file_types.is_empty() {
        if let Err(err) = platform.register_file_types(&job.dir.join(spec.app_exe), file_types) {
            let extensions: Vec<&str> = file_types.iter().map(|t| t.extension).collect();
            out.error(format!(
                "Could not register {}'s file types ({err:#}): Windows will not open {} files \
                 with it. Run Setup again.",
                spec.app_name,
                extensions.join(", ")
            ));
        }
    }
    if let Some(handler) = &spec.extras.thumbnail_handler {
        if let Err(err) = platform.register_thumbnail_handler(&job.dir, handler) {
            out.error(format!(
                "Could not register {}'s thumbnail handler ({err:#}): Explorer will not show \
                 pictures of {} files. Run Setup again.",
                spec.app_name,
                handler.extensions.join(", ")
            ));
        }
    }
    // Explorer keeps the icon it last read from a path, so after an upgrade it would go on showing
    // the old version's on the shortcuts.
    if previous.is_some() || !file_types.is_empty() || spec.extras.thumbnail_handler.is_some() {
        platform.associations_changed();
    }

    if spec.extras.no_logon_task {
        // A desktop app starts when its user starts it; a task an earlier install left must not.
        platform.remove_logon_task(out);
    } else if let Some(user) = &task_user {
        progress(0.9, &format!("Starting the {} at logon", spec.wording.noun));
        needs_attention |= !platform.start_at_logon(&job.dir, user, out);
        if let Some(secured) = secured {
            // For the same account, by the SID it is known by once the folder is its.
            needs_attention |=
                !update_task::install_step(spec, &job.dir, user, secured, platform, out);
        }
    }
    progress(1.0, "Done");
    out.info(format!(
        "installed {} {}",
        spec.app_name, manifest.app_version
    ));
    Ok(Installed { needs_attention })
}

/// The app's account, the data folder (when the product has one) and the product's own step:
/// who the logon task runs as (a SID string once known, `None` when there is no account), and
/// `false` when a step failed (reported on `out`).
fn account_steps(
    spec: &InstallerSpec,
    job: &Job,
    step: &Installing,
    platform: &mut dyn Platform,
    out: &mut Output,
    progress: &mut Progress,
) -> (Option<String>, bool) {
    let what = match job.data_dir {
        Some(_) => "Setting up the data folder".to_owned(),
        None => format!("Setting up {}", spec.the_app()),
    };
    progress(0.7, &what);
    if spec.extras.no_logon_task && job.data_dir.is_none() {
        // No task to run as the account and no folder to open to it: nothing would use it.
        return (None, (spec.post_install)(step, out));
    }
    let Some(account) = app_account(spec, job, platform, out) else {
        // Without a data folder the product's step does not wait for the account; the logon
        // task does, so the install needs attention either way.
        if job.data_dir.is_none() {
            (spec.post_install)(step, out);
        }
        return (None, false);
    };
    // The logon task names the account by SID once it is known: the same SID the data folder
    // is opened to and Setup records.
    let (sid, ok) = match &job.data_dir {
        Some(dir) => prepare_data_dir(spec, dir, &account, step, platform, out),
        None => {
            let (sid, recorded) = record_account(spec, &account, platform, out);
            (sid, (spec.post_install)(step, out) && recorded)
        }
    };
    (sid.or(Some(account)), ok)
}

/// The uninstaller: this setup exe without its payload, checked against the SHA-256 the payload
/// carries for it. `to` is a staged file, so a damaged copy is discarded, never put in place.
fn write_stub(setup: &Setup, to: &Path) -> anyhow::Result<()> {
    let mut exe = File::open(setup.exe)?;
    let mut stub = File::create(to).with_context(|| format!("writing {}", to.display()))?;
    ni_payload::copy_stub(&mut exe, setup.located, &mut stub)?;
    stub.sync_all()?;
    Ok(())
}

/// The Windows account the app runs as, as `DOMAIN\user` or a SID string:
/// - the one Setup recorded in HKLM when it last set the account up (an upgrade, whoever runs
///   it);
/// - else, on a first install, whoever is signed in to the desktop.
///
/// `None` (reported on `out`) when there is no record and no one signed in, or when the record
/// could not be read: guessing then could open the data folder to the wrong account. The logon
/// task is never asked: any user can register a task under our name.
fn app_account(
    spec: &InstallerSpec,
    job: &Job,
    platform: &mut dyn Platform,
    out: &mut Output,
) -> Option<String> {
    let the_app = spec.the_app();
    if let Some(task) = platform.existing_task_account(out) {
        out.info(format!(
            "an existing logon task of this name runs as {task} (not used to choose the account)"
        ));
    }
    let left_alone = match (job.data_dir.is_some(), spec.extras.no_logon_task) {
        (true, false) => "it will not start at logon and its data folder is not set up",
        (true, true) => "its data folder is not set up",
        (false, _) => "it will not start at logon",
    };
    match platform.stored_account() {
        Ok(Some(sid)) => {
            out.info(format!("{the_app}'s account, as Setup recorded it: {sid}"));
            Some(sid)
        }
        Ok(None) if job.console_user.is_some() => job.console_user.clone(),
        Ok(None) => {
            out.error(format!(
                "No one is signed in to this PC's desktop, so Setup cannot tell which Windows \
                 account runs {the_app}. The program is installed, but {left_alone}: run Setup \
                 again while signed in as {the_app}'s account."
            ));
            None
        }
        Err(err) => {
            let kept = match (job.data_dir.is_some(), spec.extras.no_logon_task) {
                (true, false) => "the data folder and the logon task",
                (true, true) => "the data folder",
                (false, _) => "the logon task",
            };
            out.error(format!(
                "Setup could not read which Windows account runs {the_app} ({err:#}), so it \
                 left {kept} as they were. Run Setup again; if this repeats, check the \
                 permissions of the registry key HKEY_LOCAL_MACHINE\\{}.",
                spec.account_key
            ));
            None
        }
    }
}

/// Files an earlier version installed that this one doesn't.
fn remove_obsolete(
    dir: &Path,
    previous: &Record,
    current: &Record,
    platform: &mut dyn Platform,
    out: &mut Output,
) {
    for file in &previous.files {
        if current.files.contains(file) {
            continue;
        }
        let Some(path) = in_dir(dir, file) else {
            continue;
        };
        if path.exists() && remove_file(&path, platform, out) == Removed::Now {
            out.info(format!("removed {file}, which this version no longer has"));
        }
    }
}

/// `file` (relative, with `/`) in `dir`; `None` for a path that could leave it.
pub(crate) fn in_dir(dir: &Path, file: &str) -> Option<PathBuf> {
    ni_payload::Entry {
        path: file.to_owned(),
        size: 0,
        sha256: String::new(),
    }
    .target(dir)
    .ok()
}

/// What another installer left in the install dir ([`crate::extras::Extras::obsolete_files`]).
fn remove_left_behind(spec: &InstallerSpec, dir: &Path, out: &mut Output) {
    for file in spec.extras.obsolete_files {
        let Some(path) = in_dir(dir, file) else {
            continue;
        };
        // Never at the next restart: see crate::previous.
        if crate::previous::remove_leftover(dir, &path, out) {
            out.info(format!("removed {file}, which an earlier installer left"));
        }
    }
}

/// The folders the app writes in, made and opened to every user with the install dir itself
/// ([`crate::extras::Extras::writable_dirs`]). A folder that could not be opened is reported; the
/// app then cannot write there.
fn open_writable_dirs(
    spec: &InstallerSpec,
    dir: &Path,
    platform: &mut dyn Platform,
    out: &mut Output,
) {
    let writable = spec.extras.writable_dirs;
    if writable.is_empty() {
        return;
    }
    let dirs = std::iter::once(Some(dir.to_path_buf()))
        .chain(writable.iter().map(|sub| in_dir(dir, sub)))
        .flatten();
    for writable in dirs {
        let opened = std::fs::create_dir_all(&writable)
            .map_err(anyhow::Error::from)
            .and_then(|()| platform.grant_users_modify(&writable));
        if let Err(err) = opened {
            out.error(format!(
                "Could not let every user write to {}: {err:#}",
                writable.display()
            ));
        }
    }
}

/// The data folder `dir`, its permissions and the product's own step there, and the record of the
/// app's account: its SID string once the folder is secured for it, and `false` when a step
/// failed (reported on `out`). The app is installed either way.
fn prepare_data_dir(
    spec: &InstallerSpec,
    dir: &Path,
    user: &str,
    step: &Installing,
    platform: &mut dyn Platform,
    out: &mut Output,
) -> (Option<String>, bool) {
    let (the_app, keeps) = (spec.the_app(), spec.wording.data_dir_keeps);
    // Before the product's step writes anything, so its files start with the folder's
    // permissions; and nothing is written into a folder Setup could not secure (it may be a
    // link to elsewhere).
    let sid = match platform.secure_data_dir(dir, user) {
        Ok(sid) => sid,
        Err(err) => {
            out.error(format!(
                "Could not set up {the_app}'s data folder {} for SYSTEM, the Administrators \
                 and {user} only: {err:#}. Run Setup again; until then {the_app} cannot keep \
                 {keeps} safe.",
                dir.display()
            ));
            return (None, false);
        }
    };
    // Recorded only now that the folder is the account's: an upgrade trusts this record.
    let mut ok = store_account(spec, &sid, platform, out);
    ok &= (spec.post_install)(step, out);
    (Some(sid), ok)
}

/// The app's account recorded by its SID, for a product without a data folder: its SID string,
/// and `false` when it could not be found or recorded (reported on `out`).
fn record_account(
    spec: &InstallerSpec,
    user: &str,
    platform: &mut dyn Platform,
    out: &mut Output,
) -> (Option<String>, bool) {
    match platform.account_sid(user) {
        Ok(sid) => {
            let ok = store_account(spec, &sid, platform, out);
            (Some(sid), ok)
        }
        Err(err) => {
            out.error(format!(
                "Could not find the Windows account {user} ({err:#}), so Setup did not record \
                 it as {}'s. The next upgrade will use whoever is signed in then.",
                spec.the_app()
            ));
            (None, false)
        }
    }
}

/// Record `sid` as the app's account; `false` when it could not be (reported on `out`).
fn store_account(
    spec: &InstallerSpec,
    sid: &str,
    platform: &mut dyn Platform,
    out: &mut Output,
) -> bool {
    match platform.store_account(sid) {
        Ok(()) => true,
        Err(err) => {
            out.error(format!(
                "Could not record {}'s account ({err:#}). The next upgrade will use \
                 whoever is signed in then.",
                spec.the_app()
            ));
            false
        }
    }
}

/// The app in the Start menu (in a folder with its uninstaller, or by itself:
/// [`crate::extras::Extras::start_menu_direct`]), and the desktop shortcut when asked for. The
/// shortcuts start the app as the logon task does.
fn add_shortcuts(
    spec: &InstallerSpec,
    job: &Job,
    record: &mut Record,
    platform: &mut dyn Platform,
    out: &mut Output,
) {
    let (target, arguments) = spec.launch_command(&job.dir);
    let icon = spec
        .extras
        .shortcut_icon
        .as_ref()
        .and_then(|icon| icon(&job.dir))
        .unwrap_or_else(|| job.dir.join(spec.app_exe));
    let app = Shortcut {
        target: &target,
        arguments: &arguments,
        work_dir: &job.dir,
        icon: &icon,
        description: spec.app_name,
    };
    let uninstaller = job.dir.join(layout::UNINSTALLER);
    let remove = format!("Remove {} from this PC", spec.app_name);
    let uninstall = Shortcut {
        target: &uninstaller,
        arguments: "",
        work_dir: &job.dir,
        icon: &uninstaller,
        description: &remove,
    };
    match platform.folder(Folder::Programs) {
        Ok(programs) if spec.extras.start_menu_direct => {
            let app_link = programs.join(spec.app_shortcut_name());
            add_shortcut(&app_link, &app, record, platform, out);
        }
        Ok(programs) => {
            let folder = spec.start_menu_folder(&programs);
            let app_link = folder.join(spec.app_shortcut_name());
            add_shortcut(&app_link, &app, record, platform, out);
            let uninstall_link = folder.join(spec.uninstall_shortcut_name());
            add_shortcut(&uninstall_link, &uninstall, record, platform, out);
            record.start_menu = Some(folder);
        }
        Err(err) => out.error(format!("Could not find the Start menu: {err:#}")),
    }
    if job.desktop_icon {
        match platform.folder(Folder::Desktop) {
            Ok(desktop) => {
                let link = desktop.join(spec.app_shortcut_name());
                add_shortcut(&link, &app, record, platform, out);
            }
            Err(err) => out.error(format!("Could not find the desktop: {err:#}")),
        }
    }
}

/// The Start-menu shortcuts the replaced version made that this one did not, and their folder once
/// empty: the app would be in the Start menu twice, and the uninstaller, which goes by the new
/// record, would leave the old ones. They stay when this install's own could not be made.
fn remove_moved_shortcuts(
    spec: &InstallerSpec,
    previous: &Record,
    record: &Record,
    platform: &mut dyn Platform,
    out: &mut Output,
) {
    let Ok(programs) = platform.folder(Folder::Programs) else {
        return;
    };
    let in_start_menu = |link: &Path| spec.is_start_menu_shortcut(&programs, link);
    if !record.shortcuts.iter().any(|link| in_start_menu(link)) {
        return;
    }
    for link in &previous.shortcuts {
        if in_start_menu(link) && !record.shortcuts.contains(link) {
            let _ = remove_file(link, platform, out);
        }
    }
    let folder = spec.start_menu_folder(&programs);
    if previous.start_menu.as_ref() == Some(&folder) && record.start_menu.is_none() {
        // Only when empty: a shortcut someone else put there stays, and so does the folder.
        let _ = std::fs::remove_dir(folder);
    }
}

fn add_shortcut(
    link: &Path,
    shortcut: &Shortcut,
    record: &mut Record,
    platform: &mut dyn Platform,
    out: &mut Output,
) {
    let made = link
        .parent()
        .map_or(Ok(()), std::fs::create_dir_all)
        .map_err(anyhow::Error::from)
        .and_then(|()| platform.create_shortcut(link, shortcut));
    match made {
        Ok(()) => record.shortcuts.push(link.to_path_buf()),
        Err(err) => out.error(format!(
            "Could not create the shortcut {}: {err:#}",
            link.display()
        )),
    }
}

#[cfg(test)]
#[path = "install_tests.rs"]
pub(crate) mod tests;

#[cfg(test)]
#[path = "install_extras_tests.rs"]
mod extras_tests;

#[cfg(test)]
#[path = "install_desktop_tests.rs"]
mod desktop_tests;
