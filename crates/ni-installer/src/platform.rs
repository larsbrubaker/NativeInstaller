//! Everything the install and uninstall steps ([`crate::install`], [`crate::uninstall`]) do
//! outside the install dir and the data dir's files, behind one trait, so the steps run against
//! a recording fake in tests and against Windows ([`crate::system`]) on a real PC.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use crate::extras::FileType;
use crate::logon_task::{self, Scheduler};
use crate::output::Output;
use crate::spec::InstallerSpec;
use crate::system::{self, Folder, Shortcut, UninstallEntry};
use crate::thumbnail::ThumbnailHandler;
use crate::update_task;

pub trait Platform {
    /// Stop the running app, so its files can be replaced; whether it was running.
    fn stop_app(&mut self, out: &mut Output) -> bool;
    /// Start the app in `app_dir`, best effort: after an upgrade that failed once this run had
    /// stopped it, after an unattended update, and from the finish page. Through its logon task,
    /// or, for a desktop app without one ([`crate::extras::Extras::no_logon_task`]), as the
    /// desktop's user, unelevated. A failure is logged, not an error.
    fn start_app(&mut self, app_dir: &Path, out: &mut Output);
    /// Whether the app is running, waiting up to `within` for it to start.
    fn app_runs(&mut self, within: Duration) -> bool;
    /// Register the logon task that starts the app in `app_dir` for `user`. `false` when it
    /// failed (and was reported on `out`).
    fn start_at_logon(&mut self, app_dir: &Path, user: &str, out: &mut Output) -> bool;
    /// The account an existing logon task of our name runs as, FOR THE LOG ONLY. Any user can
    /// register a task under our name, so this never decides the app's account; the account
    /// Setup recorded in HKLM ([`Platform::stored_account`]) does.
    fn existing_task_account(&mut self, out: &mut Output) -> Option<String>;
    /// The app's account as Setup recorded it (a SID string): `Ok(None)` before the first
    /// install, `Err` when it could not be read.
    fn stored_account(&mut self) -> anyhow::Result<Option<String>>;
    /// Record the app's account (a SID string).
    fn store_account(&mut self, sid: &str) -> anyhow::Result<()>;
    /// Remove the recorded account (uninstall).
    fn forget_account(&mut self) -> anyhow::Result<()>;
    /// Stop the app and remove the logon task.
    fn remove_app(&mut self, out: &mut Output);
    /// Remove a logon task of our name, for a product that registers none: one an earlier
    /// install left must not start the app at logon.
    fn remove_logon_task(&mut self, out: &mut Output);
    /// Register `types` for every user, opened by the app exe `app`
    /// ([`crate::extras::Extras::file_types`]).
    fn register_file_types(&mut self, app: &Path, types: &[FileType]) -> anyhow::Result<()>;
    /// Remove what [`Platform::register_file_types`] wrote, and only that.
    fn unregister_file_types(&mut self, types: &[FileType]) -> anyhow::Result<()>;
    /// Register the thumbnail handler whose DLL is in the install dir `dir`
    /// ([`crate::extras::Extras::thumbnail_handler`], [`crate::thumbnail::register`]).
    fn register_thumbnail_handler(
        &mut self,
        dir: &Path,
        handler: &ThumbnailHandler,
    ) -> anyhow::Result<()>;
    /// Remove what [`Platform::register_thumbnail_handler`] wrote, and never another app's
    /// handler ([`crate::thumbnail::unregister`]).
    fn unregister_thumbnail_handler(&mut self, handler: &ThumbnailHandler) -> anyhow::Result<()>;
    /// Tell Explorer the file types or their handlers changed, so it re-reads them (icons, "Open
    /// with", thumbnails) now rather than at the next sign-in: once, after all of them.
    fn associations_changed(&mut self);
    /// Remove the Apps & Features entry `key` of the installer this one replaces
    /// ([`crate::extras::Extras::previous_entry`]): whether there was one.
    fn delete_previous_entry(&mut self, key: &str) -> anyhow::Result<bool>;
    /// Register the update task ([`crate::update_task`]) for the app in `app_dir`, runnable by
    /// its account `sid`. `false` when it failed (and was reported on `out`).
    fn register_update_task(&mut self, app_dir: &Path, sid: &str, out: &mut Output) -> bool;
    /// Remove the update task (uninstall).
    fn remove_update_task(&mut self, out: &mut Output);
    /// Make the install folder `dir` admin-only (`system::secure_install_dir`), before any file
    /// goes in: a product with unattended updates runs its uninstaller from there as SYSTEM.
    fn secure_install_dir(&mut self, dir: &Path) -> anyhow::Result<()>;
    /// `dir`'s uninstaller, `dir` and every folder above it meet [`crate::admin_only`]'s rule.
    fn check_admin_only(&mut self, dir: &Path) -> anyhow::Result<()>;
    /// Record how the last unattended update went (JSON, [`crate::apply_update::UpdateResult`])
    /// under the product's key.
    fn store_update_result(&mut self, json: &str) -> anyhow::Result<()>;
    /// Make the data folder `dir` if needed and let only SYSTEM, the Administrators and `user`
    /// (`DOMAIN\user` or a SID string) into it; the account's SID string.
    fn secure_data_dir(&mut self, dir: &Path, user: &str) -> anyhow::Result<String>;
    /// The SID string of the account `user` (`DOMAIN\user` or a SID string): for a product
    /// without a data folder, whose account Setup records all the same.
    fn account_sid(&mut self, user: &str) -> anyhow::Result<String>;
    /// Let every user modify the folder `dir` and what is in it
    /// ([`crate::extras::Extras::writable_dirs`]).
    fn grant_users_modify(&mut self, dir: &Path) -> anyhow::Result<()>;
    /// A new, empty folder whose name starts with `prefix` that only SYSTEM and the
    /// Administrators may touch, for what runs elevated from it: the prerequisites' installers
    /// ([`crate::prerequisites`]) and the unattended update's Setup ([`crate::apply_update`]).
    fn scratch_dir(&mut self, prefix: &str) -> anyhow::Result<PathBuf>;
    /// Whether a prerequisite's file is there (outside the install dir).
    fn exists(&mut self, path: &Path) -> bool;
    /// Run an installer (a prerequisite's, or the update's Setup) in its own folder and wait for
    /// it, at most `limit`: its exit code, `None` when it was stopped at the limit.
    fn run(&mut self, exe: &Path, args: &[&str], limit: Duration) -> anyhow::Result<Option<i32>>;
    fn folder(&mut self, folder: Folder) -> anyhow::Result<PathBuf>;
    fn create_shortcut(&mut self, link: &Path, shortcut: &Shortcut) -> anyhow::Result<()>;
    fn write_entry(&mut self, entry: &UninstallEntry) -> anyhow::Result<()>;
    fn delete_entry(&mut self) -> anyhow::Result<()>;
    /// Move `from` over `to`, or delete it, at the next restart.
    fn at_restart(&mut self, from: &Path, to: Option<&Path>) -> anyhow::Result<()>;
}

/// The PC Setup runs on, for the product `spec` describes.
pub struct Host {
    pub spec: Arc<InstallerSpec>,
    pub scheduler: Scheduler,
    /// The update task's, for a product with unattended updates.
    pub update_scheduler: Option<Scheduler>,
}

impl Host {
    pub fn new(spec: Arc<InstallerSpec>) -> Self {
        let scheduler = Scheduler::new(spec.task_name);
        let update_scheduler = update_task::scheduler(&spec.extras);
        Self {
            spec,
            scheduler,
            update_scheduler,
        }
    }
}

impl Platform for Host {
    fn stop_app(&mut self, out: &mut Output) -> bool {
        // A supervisor waiting to start a crashed app again counts: the app is meant to run.
        let was_running = self.spec.app_is_running(system::is_running);
        logon_task::stop_app(&self.spec, &mut self.scheduler, out);
        was_running
    }

    fn start_app(&mut self, app_dir: &Path, out: &mut Output) {
        if self.spec.extras.no_logon_task {
            let the_app = self.spec.the_app();
            let (command, arguments) = self.spec.launch_command(app_dir);
            match system::launch_unelevated(&command, &arguments, app_dir) {
                Ok(()) => out.info(format!("started {the_app} as the desktop's user")),
                Err(err) => out.info(format!("{the_app} could not be started: {err:#}")),
            }
            return;
        }
        if self.scheduler.start(out).is_err() {
            out.info(format!(
                "the {} could not be started again; it starts at the next logon",
                self.spec.wording.noun
            ));
        }
    }

    fn app_runs(&mut self, within: Duration) -> bool {
        let until = std::time::Instant::now() + within;
        loop {
            if system::is_running(self.spec.app_exe) {
                return true;
            }
            if std::time::Instant::now() >= until {
                return false;
            }
            std::thread::sleep(Duration::from_millis(500));
        }
    }

    fn start_at_logon(&mut self, app_dir: &Path, user: &str, out: &mut Output) -> bool {
        out.info(format!("logon task user: {user}"));
        logon_task::register(&self.spec, app_dir, user, &mut self.scheduler, out)
    }

    fn existing_task_account(&mut self, out: &mut Output) -> Option<String> {
        let xml = self.scheduler.query(out).ok().flatten()?;
        logon_task::principal(&xml)
    }

    fn stored_account(&mut self) -> anyhow::Result<Option<String>> {
        system::stored_account(self.spec.account_key, self.spec.account_value)
    }

    fn store_account(&mut self, sid: &str) -> anyhow::Result<()> {
        system::store_account(self.spec.account_key, self.spec.account_value, sid)
    }

    fn forget_account(&mut self) -> anyhow::Result<()> {
        system::forget_account(self.spec.account_key)
    }

    fn remove_app(&mut self, out: &mut Output) {
        logon_task::stop_app(&self.spec, &mut self.scheduler, out);
        logon_task::unregister(&mut self.scheduler, out);
    }

    fn remove_logon_task(&mut self, out: &mut Output) {
        logon_task::unregister(&mut self.scheduler, out);
    }

    fn register_file_types(&mut self, app: &Path, types: &[FileType]) -> anyhow::Result<()> {
        system::register_file_types(app, types)
    }

    fn unregister_file_types(&mut self, types: &[FileType]) -> anyhow::Result<()> {
        system::unregister_file_types(types)
    }

    fn register_thumbnail_handler(
        &mut self,
        dir: &Path,
        handler: &ThumbnailHandler,
    ) -> anyhow::Result<()> {
        system::register_thumbnail_handler(dir, handler)
    }

    fn unregister_thumbnail_handler(&mut self, handler: &ThumbnailHandler) -> anyhow::Result<()> {
        system::unregister_thumbnail_handler(handler)
    }

    fn associations_changed(&mut self) {
        system::associations_changed();
    }

    fn delete_previous_entry(&mut self, key: &str) -> anyhow::Result<bool> {
        system::delete_previous_entry(key)
    }

    fn register_update_task(&mut self, app_dir: &Path, sid: &str, out: &mut Output) -> bool {
        let Some(scheduler) = &mut self.update_scheduler else {
            return true;
        };
        if self.scheduler.hung() {
            // Task Scheduler stopped answering the logon task's call: asking again only waits.
            scheduler.mark_hung();
        }
        update_task::register(&self.spec, app_dir, sid, scheduler, out)
    }

    fn remove_update_task(&mut self, out: &mut Output) {
        if let Some(scheduler) = &mut self.update_scheduler {
            if self.scheduler.hung() {
                scheduler.mark_hung();
            }
            update_task::unregister(scheduler, out);
        }
    }

    fn store_update_result(&mut self, json: &str) -> anyhow::Result<()> {
        system::store_update_result(self.spec.account_key, json)
    }

    fn secure_install_dir(&mut self, dir: &Path) -> anyhow::Result<()> {
        system::secure_install_dir(dir)
    }

    fn check_admin_only(&mut self, dir: &Path) -> anyhow::Result<()> {
        system::check_admin_only(dir)
    }

    fn secure_data_dir(&mut self, dir: &Path, user: &str) -> anyhow::Result<String> {
        system::secure_data_dir(dir, user)
    }

    fn account_sid(&mut self, user: &str) -> anyhow::Result<String> {
        system::account_sid(user)
    }

    fn grant_users_modify(&mut self, dir: &Path) -> anyhow::Result<()> {
        system::grant_users_modify(dir)
    }

    /// Unguessably named under `%TEMP%` and admin-only, as the uninstaller's copy is: an
    /// installer run elevated from a folder another account could write to could be swapped
    /// first.
    fn scratch_dir(&mut self, prefix: &str) -> anyhow::Result<PathBuf> {
        let dir = std::env::temp_dir().join(format!("{prefix}{}", uuid::Uuid::new_v4()));
        std::fs::create_dir(&dir)
            .map_err(|err| anyhow::anyhow!("creating {}: {err}", dir.display()))?;
        if let Err(err) = system::secure_admin_only(&dir) {
            let _ = std::fs::remove_dir(&dir);
            return Err(err);
        }
        Ok(dir)
    }

    fn exists(&mut self, path: &Path) -> bool {
        path.exists()
    }

    fn run(&mut self, exe: &Path, args: &[&str], limit: Duration) -> anyhow::Result<Option<i32>> {
        system::run_limited(exe, args, limit)
    }

    fn folder(&mut self, folder: Folder) -> anyhow::Result<PathBuf> {
        system::known_folder(folder)
    }

    fn create_shortcut(&mut self, link: &Path, shortcut: &Shortcut) -> anyhow::Result<()> {
        system::create_shortcut(link, shortcut)
    }

    fn write_entry(&mut self, entry: &UninstallEntry) -> anyhow::Result<()> {
        system::write_entry(&self.spec.uninstall_key(), entry)
    }

    fn delete_entry(&mut self) -> anyhow::Result<()> {
        system::delete_entry(&self.spec.uninstall_key())
    }

    fn at_restart(&mut self, from: &Path, to: Option<&Path>) -> anyhow::Result<()> {
        system::at_restart(from, to)
    }
}

#[cfg(test)]
pub mod fake {
    use super::*;

    /// Records what the steps asked for; the folders are real directories (under a test's temp
    /// dir), the rest is pretend.
    #[derive(Default)]
    pub struct Fake {
        pub programs: PathBuf,
        pub desktop: PathBuf,
        pub calls: Vec<String>,
        pub shortcuts: Vec<(PathBuf, String)>,
        /// Each shortcut's icon, in the same order.
        pub icons: Vec<PathBuf>,
        pub entry: Option<UninstallEntry>,
        /// `(app dir, user)` of the logon task.
        pub task: Option<(PathBuf, String)>,
        pub task_fails: bool,
        pub secure_fails: bool,
        /// The app was running when Setup stopped it.
        pub running: bool,
        /// A logon task of our name that someone else registered, naming this account.
        pub existing_task: Option<String>,
        /// The account Setup recorded in HKLM.
        pub stored_account: Option<String>,
        pub account_read_fails: bool,
        /// Where the prerequisites' scratch folders go (a real directory).
        pub scratch: PathBuf,
        /// Prerequisite files that "exist".
        pub installed: Vec<PathBuf>,
        /// The prerequisites' installers that ran, with their arguments.
        pub ran: Vec<(PathBuf, Vec<String>)>,
        /// The prerequisites' installers run out of time.
        pub run_times_out: bool,
        /// Their exit code otherwise.
        pub run_exit_code: i32,
        /// The file types registered, as `<extension>=<ProgID> <app exe>`.
        pub file_types: Vec<String>,
        /// HKLM as the thumbnail handler's registration left it.
        pub registry: crate::thumbnail::MemoryRegistry,
        /// Apps & Features entries of other installers that "exist".
        pub previous_entries: Vec<String>,
        /// The app dir `start_app` was last given.
        pub started_in: Option<PathBuf>,
        /// The bytes of each program `run` ran, as they were when it ran.
        pub ran_bytes: Vec<Vec<u8>>,
        /// `(app dir, account SID)` of the update task.
        pub update_task: Option<(PathBuf, String)>,
        pub update_task_fails: bool,
        /// The last update result recorded (JSON).
        pub update_result: Option<String>,
        /// The app runs again after the update's Setup (`app_runs`).
        pub app_back: bool,
        /// How many files the install folder held when it was made admin-only.
        pub files_when_secured: Option<usize>,
        pub secure_install_fails: bool,
        /// Why the install folder is not admin-only, when the check should say so.
        pub not_admin_only: Option<String>,
    }

    impl Fake {
        /// The SID string the fake gives an account name.
        pub fn sid_of(user: &str) -> String {
            if user.starts_with("S-1-") {
                user.to_owned()
            } else {
                format!("S-1-5-21-fake-{user}")
            }
        }
    }

    impl Platform for Fake {
        fn stop_app(&mut self, _out: &mut Output) -> bool {
            self.calls.push("stop".into());
            self.running
        }
        fn start_app(&mut self, app_dir: &Path, _out: &mut Output) {
            self.calls.push("start app".into());
            self.started_in = Some(app_dir.to_path_buf());
        }
        fn app_runs(&mut self, _within: Duration) -> bool {
            self.app_back
        }
        fn start_at_logon(&mut self, app_dir: &Path, user: &str, _out: &mut Output) -> bool {
            self.calls.push("logon task".into());
            self.task = Some((app_dir.to_path_buf(), user.to_owned()));
            !self.task_fails
        }
        fn existing_task_account(&mut self, _out: &mut Output) -> Option<String> {
            self.existing_task.clone()
        }
        fn stored_account(&mut self) -> anyhow::Result<Option<String>> {
            if self.account_read_fails {
                anyhow::bail!("reading HKLM: access denied");
            }
            Ok(self.stored_account.clone())
        }
        fn store_account(&mut self, sid: &str) -> anyhow::Result<()> {
            self.calls.push(format!("store account {sid}"));
            self.stored_account = Some(sid.to_owned());
            Ok(())
        }
        fn forget_account(&mut self) -> anyhow::Result<()> {
            self.calls.push("forget account".into());
            self.stored_account = None;
            Ok(())
        }
        fn remove_app(&mut self, _out: &mut Output) {
            self.calls.push("remove app".into());
        }
        fn remove_logon_task(&mut self, _out: &mut Output) {
            self.calls.push("remove logon task".into());
        }
        fn register_file_types(&mut self, app: &Path, types: &[FileType]) -> anyhow::Result<()> {
            self.calls.push("register file types".into());
            for t in types {
                self.file_types
                    .push(format!("{}={} {}", t.extension, t.prog_id, app.display()));
            }
            Ok(())
        }
        fn unregister_file_types(&mut self, types: &[FileType]) -> anyhow::Result<()> {
            self.calls.push("unregister file types".into());
            self.file_types.retain(|line| {
                !types
                    .iter()
                    .any(|t| line.starts_with(&format!("{}={} ", t.extension, t.prog_id)))
            });
            Ok(())
        }
        fn register_thumbnail_handler(
            &mut self,
            dir: &Path,
            handler: &ThumbnailHandler,
        ) -> anyhow::Result<()> {
            self.calls.push("register thumbnail handler".into());
            crate::thumbnail::register(&mut self.registry, dir, handler)
        }
        fn unregister_thumbnail_handler(
            &mut self,
            handler: &ThumbnailHandler,
        ) -> anyhow::Result<()> {
            self.calls.push("unregister thumbnail handler".into());
            crate::thumbnail::unregister(&mut self.registry, handler)
        }
        fn associations_changed(&mut self) {
            self.calls.push("associations changed".into());
        }
        fn delete_previous_entry(&mut self, key: &str) -> anyhow::Result<bool> {
            self.calls.push(format!("delete previous entry {key}"));
            let found = self.previous_entries.iter().any(|k| k == key);
            self.previous_entries.retain(|k| k != key);
            Ok(found)
        }
        fn register_update_task(&mut self, app_dir: &Path, sid: &str, _out: &mut Output) -> bool {
            self.calls.push("update task".into());
            self.update_task = Some((app_dir.to_path_buf(), sid.to_owned()));
            !self.update_task_fails
        }
        fn remove_update_task(&mut self, _out: &mut Output) {
            self.calls.push("remove update task".into());
            self.update_task = None;
        }
        fn store_update_result(&mut self, json: &str) -> anyhow::Result<()> {
            self.update_result = Some(json.to_owned());
            Ok(())
        }
        fn secure_install_dir(&mut self, dir: &Path) -> anyhow::Result<()> {
            self.calls.push(format!("admin-only {}", dir.display()));
            self.files_when_secured = Some(std::fs::read_dir(dir)?.count());
            if self.secure_install_fails {
                anyhow::bail!("{} is held open by another program", dir.display());
            }
            Ok(())
        }
        fn check_admin_only(&mut self, dir: &Path) -> anyhow::Result<()> {
            self.calls
                .push(format!("check admin-only {}", dir.display()));
            match &self.not_admin_only {
                Some(problem) => anyhow::bail!("{problem}"),
                None => Ok(()),
            }
        }
        fn secure_data_dir(&mut self, dir: &Path, user: &str) -> anyhow::Result<String> {
            self.calls
                .push(format!("secure {} for {user}", dir.display()));
            if self.secure_fails {
                anyhow::bail!("{} is a junction or link, not a folder", dir.display());
            }
            std::fs::create_dir_all(dir)?;
            Ok(Self::sid_of(user))
        }
        fn account_sid(&mut self, user: &str) -> anyhow::Result<String> {
            Ok(Self::sid_of(user))
        }
        fn grant_users_modify(&mut self, dir: &Path) -> anyhow::Result<()> {
            self.calls.push(format!("grant users {}", dir.display()));
            Ok(())
        }
        fn scratch_dir(&mut self, prefix: &str) -> anyhow::Result<PathBuf> {
            let dir = self
                .scratch
                .join(format!("{prefix}{}", uuid::Uuid::new_v4().simple()));
            std::fs::create_dir_all(&dir)?;
            Ok(dir)
        }
        fn exists(&mut self, path: &Path) -> bool {
            self.installed.iter().any(|p| p == path)
        }
        fn run(
            &mut self,
            exe: &Path,
            args: &[&str],
            _limit: Duration,
        ) -> anyhow::Result<Option<i32>> {
            self.ran.push((
                exe.to_path_buf(),
                args.iter().map(|a| a.to_string()).collect(),
            ));
            self.ran_bytes.push(std::fs::read(exe).unwrap_or_default());
            Ok((!self.run_times_out).then_some(self.run_exit_code))
        }
        fn folder(&mut self, folder: Folder) -> anyhow::Result<PathBuf> {
            Ok(match folder {
                Folder::Programs => self.programs.clone(),
                Folder::Desktop => self.desktop.clone(),
            })
        }
        fn create_shortcut(&mut self, link: &Path, shortcut: &Shortcut) -> anyhow::Result<()> {
            std::fs::write(link, b"lnk")?;
            self.shortcuts.push((
                link.to_path_buf(),
                format!("{} {}", shortcut.target.display(), shortcut.arguments),
            ));
            self.icons.push(shortcut.icon.to_path_buf());
            Ok(())
        }
        fn write_entry(&mut self, entry: &UninstallEntry) -> anyhow::Result<()> {
            self.entry = Some(entry.clone());
            Ok(())
        }
        fn delete_entry(&mut self) -> anyhow::Result<()> {
            self.calls.push("delete entry".into());
            self.entry = None;
            Ok(())
        }
        fn at_restart(&mut self, from: &Path, _to: Option<&Path>) -> anyhow::Result<()> {
            self.calls.push(format!("at restart {}", from.display()));
            Ok(())
        }
    }
}
