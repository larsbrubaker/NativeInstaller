//! Removing the product: its own step first ([`InstallerSpec::pre_uninstall`]), then stop the
//! app, remove the logon task (and the update task, [`crate::update_task`]), the product's
//! file types and its thumbnail handler (before its DLL goes, so Explorer loads it no more), the
//! files Setup installed (as `uninstall.json` records them) and the task
//! definition, the shortcuts, the Apps & Features entry and Setup's record of the app's account
//! (with the last update's result), and what the product says its app leaves there
//! ([`crate::extras::Extras`]'s
//! `uninstall_files` and `uninstall_dirs`). Anything else in the install dir (a file a technician
//! put there) is left, and so is the dir then.
//!
//! The data folder ([`InstallerSpec::data_dir`]) is left too, so a reinstall carries on where
//! this one stopped (its settings, say). It stays limited to SYSTEM, the Administrators and the
//! app's account.

use std::path::Path;

use crate::install::{in_dir, Record};
use crate::logon_task;
use crate::output::Output;
use crate::platform::Platform;
use crate::spec::InstallerSpec;
use crate::staged::{remove_file, Removed};
use crate::system::Folder;

/// Uninstall the product installed in `dir`. `progress` as for [`crate::install::install`].
pub fn uninstall(
    spec: &InstallerSpec,
    dir: &Path,
    platform: &mut dyn Platform,
    out: &mut Output,
    progress: &mut crate::install::Progress,
) -> anyhow::Result<()> {
    out.info(format!(
        "uninstalling {} from {}",
        spec.app_name,
        dir.display()
    ));
    if let Some(pre_uninstall) = &spec.pre_uninstall {
        pre_uninstall(dir, out);
    }
    progress(0.0, &format!("{} {}", spec.stopping(), spec.app_name));
    platform.remove_app(out);
    let file_types = spec.extras.file_types;
    if !file_types.is_empty() {
        if let Err(err) = platform.unregister_file_types(file_types) {
            out.info(format!("could not remove every file type: {err:#}"));
        }
    }
    if let Some(handler) = &spec.extras.thumbnail_handler {
        if let Err(err) = platform.unregister_thumbnail_handler(handler) {
            out.info(format!("could not remove the thumbnail handler: {err:#}"));
        }
    }
    if !file_types.is_empty() || spec.extras.thumbnail_handler.is_some() {
        platform.associations_changed();
    }
    if spec.extras.update.is_some() {
        platform.remove_update_task(out);
    }
    if let Err(err) = platform.forget_account() {
        out.info(format!(
            "could not remove the record of {}'s account: {err:#}",
            spec.the_app()
        ));
    }

    progress(0.4, "Removing files");
    let record = Record::read(dir).unwrap_or_else(|| {
        out.info(format!(
            "no {} in {}: removing the files every version installs",
            crate::layout::RECORD,
            dir.display()
        ));
        Record {
            files: spec.installed_files(),
            ..Record::default()
        }
    });
    let mut at_restart = false;
    let extras = &spec.extras;
    for file in record
        .files
        .iter()
        .map(String::as_str)
        .chain(extras.uninstall_files.iter().copied())
    {
        if let Some(path) = in_dir(dir, &file.replace('\\', "/")) {
            at_restart |= remove_file(&path, platform, out) == Removed::AtRestart;
        }
    }
    for path in [logon_task::xml_path(spec.task_name, dir), Record::path(dir)] {
        at_restart |= remove_file(&path, platform, out) == Removed::AtRestart;
    }
    // What the app made there, with everything in it ([`crate::extras::Extras::uninstall_dirs`]).
    for sub in extras.uninstall_dirs {
        let Some(path) = in_dir(dir, sub).filter(|path| path.is_dir()) else {
            continue;
        };
        if let Err(err) = std::fs::remove_dir_all(&path) {
            out.info(format!("could not remove {}: {err}", path.display()));
        }
    }
    remove_empty_dirs(dir, &record, at_restart, platform, out);

    progress(0.8, "Removing the shortcuts");
    // Only `.lnk` files in the two places Setup puts them: uninstall.json lies in the install dir,
    // and a damaged or edited one must not make the uninstaller delete anything else.
    let programs = platform.folder(Folder::Programs).ok();
    let start_menu = programs
        .as_deref()
        .map(|programs| spec.start_menu_folder(programs));
    let desktop = platform.folder(Folder::Desktop).ok();
    let ours = |link: &Path| {
        let on_desktop = link
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("lnk"))
            && link.parent().is_some_and(|p| Some(p) == desktop.as_deref());
        on_desktop
            || programs
                .as_deref()
                .is_some_and(|programs| spec.is_start_menu_shortcut(programs, link))
    };
    for link in record.shortcuts.iter().filter(|link| ours(link)) {
        let _ = remove_file(link, platform, out);
    }
    if let Some(folder) = record
        .start_menu
        .as_ref()
        .filter(|f| Some(f.as_path()) == start_menu.as_deref())
    {
        let _ = std::fs::remove_dir(folder);
    }
    if let Err(err) = platform.delete_entry() {
        out.error(format!(
            "Could not remove {} from Apps & Features: {err:#}",
            spec.app_name
        ));
    }
    progress(1.0, "Done");
    if !dir.exists() {
        out.info(format!("removed {}", dir.display()));
    } else if at_restart {
        out.info(format!(
            "{} goes at the next restart, with the file still in use",
            dir.display()
        ));
    } else {
        out.info(format!(
            "{} is left: it holds files Setup did not install",
            dir.display()
        ));
    }
    Ok(())
}

/// The folders the installed files were in, then the install dir itself, each only when nothing
/// is left in it. With a file going at the next restart (`at_restart`), the folders go then too,
/// after it.
fn remove_empty_dirs(
    dir: &Path,
    record: &Record,
    at_restart: bool,
    platform: &mut dyn Platform,
    out: &mut Output,
) {
    let mut subdirs: Vec<&str> = record
        .files
        .iter()
        .filter_map(|file| file.rsplit_once('/').map(|(parent, _)| parent))
        .collect();
    subdirs.sort_by_key(|parent| std::cmp::Reverse(parent.len()));
    subdirs.dedup();
    for sub in subdirs {
        let _ = std::fs::remove_dir(dir.join(sub.replace('/', std::path::MAIN_SEPARATOR_STR)));
    }
    if std::fs::remove_dir(dir).is_err() && dir.exists() && at_restart {
        // Windows runs the restart's deletes in the order they were asked for, so the folder
        // goes after the file in it.
        if let Err(err) = platform.at_restart(dir, None) {
            out.info(format!("{} stays: {err:#}", dir.display()));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::install::tests::{bench, data, job, run, FILES};

    #[test]
    fn everything_setup_put_there_goes_and_the_data_folder_stays() {
        let mut bench = bench(&FILES);
        let job = job(&bench);
        run(&mut bench, &job).0.unwrap();
        // The definition the real logon task step keeps beside the program.
        std::fs::write(logon_task::xml_path(bench.spec.task_name, &job.dir), "xml").unwrap();
        let shortcuts = Record::read(&job.dir).unwrap().shortcuts;
        assert!(shortcuts.iter().all(|s| s.exists()));

        let mut out = Output::stdout();
        uninstall(
            &bench.spec,
            &job.dir,
            &mut bench.fake,
            &mut out,
            &mut |_, _| {},
        )
        .unwrap();
        assert!(!job.dir.exists(), "nothing else was there");
        assert!(shortcuts.iter().all(|s| !s.exists()));
        assert!(!bench
            .dir
            .path()
            .join("programs")
            .join(bench.spec.app_name)
            .exists());
        assert!(bench.fake.entry.is_none());
        assert!(bench.fake.calls.contains(&"remove app".to_owned()));
        assert!(bench.fake.calls.contains(&"forget account".to_owned()));
        assert_eq!(
            bench.fake.stored_account, None,
            "the record goes with the key"
        );
        assert!(
            data(&job).join("settings.txt").exists(),
            "a reinstall keeps the product's data"
        );
    }

    /// The product's own step runs first, while everything is still in place.
    #[test]
    fn the_products_step_runs_before_anything_is_removed() {
        let mut bench = bench(&FILES);
        let job = job(&bench);
        run(&mut bench, &job).0.unwrap();
        bench.spec.pre_uninstall = Some(Box::new(|dir, out| {
            let still_there = dir.join("sample-app.exe").exists();
            out.info(format!(
                "product step: the app is still there: {still_there}"
            ));
        }));
        let lines = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let seen = std::sync::Arc::clone(&lines);
        let mut out = Output::with_sink(move |line| seen.lock().unwrap().push(line.to_owned()));
        bench.fake.calls.clear();
        uninstall(
            &bench.spec,
            &job.dir,
            &mut bench.fake,
            &mut out,
            &mut |_, _| {},
        )
        .unwrap();
        let lines = lines.lock().unwrap().clone();
        assert_eq!(
            lines.get(1).map(String::as_str),
            Some("product step: the app is still there: true"),
            "{lines:?}"
        );
        assert!(!job.dir.join("sample-app.exe").exists());
    }

    #[test]
    fn only_shortcuts_where_setup_puts_them_are_removed() {
        let mut bench = bench(&FILES);
        let job = job(&bench);
        run(&mut bench, &job).0.unwrap();
        // An uninstall.json edited to point elsewhere.
        let elsewhere = bench.dir.path().join("elsewhere");
        std::fs::create_dir_all(&elsewhere).unwrap();
        let precious = elsewhere.join("precious.lnk");
        let not_a_link = bench.dir.path().join("desktop").join("notes.txt");
        std::fs::write(&precious, "keep").unwrap();
        std::fs::write(&not_a_link, "keep").unwrap();
        let mut record = Record::read(&job.dir).unwrap();
        record
            .shortcuts
            .extend([precious.clone(), not_a_link.clone()]);
        // An empty folder that is not the Start-menu folder: left, though removing it would work.
        let empty = bench.dir.path().join("empty");
        std::fs::create_dir_all(&empty).unwrap();
        record.start_menu = Some(empty.clone());
        record.write(&job.dir).unwrap();

        uninstall(
            &bench.spec,
            &job.dir,
            &mut bench.fake,
            &mut Output::stdout(),
            &mut |_, _| {},
        )
        .unwrap();
        assert!(precious.exists() && not_a_link.exists() && empty.exists());
        let desktop_link = bench.dir.path().join("desktop").join("Sample App.lnk");
        assert!(!desktop_link.exists(), "Setup's own shortcut still goes");
    }

    #[test]
    fn a_file_setup_did_not_install_keeps_the_folder() {
        let mut bench = bench(&FILES);
        let job = job(&bench);
        run(&mut bench, &job).0.unwrap();
        std::fs::write(job.dir.join("notes.txt"), "mine").unwrap();
        uninstall(
            &bench.spec,
            &job.dir,
            &mut bench.fake,
            &mut Output::stdout(),
            &mut |_, _| {},
        )
        .unwrap();
        assert!(job.dir.join("notes.txt").exists());
        assert!(!job.dir.join("sample-app.exe").exists());
        assert!(!job.dir.join("uninstall.exe").exists());
    }

    /// Without its record, the uninstaller removes the files every version installs.
    #[test]
    fn without_a_record_the_files_every_version_installs_go() {
        let mut bench = bench(&FILES);
        let job = job(&bench);
        run(&mut bench, &job).0.unwrap();
        std::fs::remove_file(Record::path(&job.dir)).unwrap();
        uninstall(
            &bench.spec,
            &job.dir,
            &mut bench.fake,
            &mut Output::stdout(),
            &mut |_, _| {},
        )
        .unwrap();
        assert!(!job.dir.exists(), "every installed file was on the list");
    }
}
