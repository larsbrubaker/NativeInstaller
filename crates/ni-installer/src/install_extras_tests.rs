// Tests for `install.rs` and `uninstall.rs` with the optional capabilities of `extras.rs` turned
// on for the sample product: no data folder, the product's switches and choices, folders every
// user may write to, another installer's leftovers, the app run through a console host, the
// product's icons, what the uninstaller removes besides the record, and unattended updates' task.
// The bench is `install_tests.rs`'s.

use super::tests::{bench, data, job, run, Bench, FILES};
use super::*;
use crate::extras::{Choices, UpdateTask};
use crate::uninstall::uninstall;

/// The sample with unattended updates on; the helper's answer is never asked for here.
fn with_updates() -> Bench {
    let mut bench = bench(&FILES);
    bench.spec.extras.update = Some(UpdateTask {
        task_name: "Example Sample App Update",
        min_version: "9.0",
        find: Box::new(|_| Err("not asked in these tests".into())),
    });
    bench
}

/// The update task goes in with the logon task, for the same account by its SID, on every
/// install; it is removed with the logon task. A product without unattended updates has none.
#[test]
fn unattended_updates_register_the_update_task_for_the_apps_account() {
    let mut bench = with_updates();
    let job = job(&bench);
    let (result, _) = run(&mut bench, &job);
    assert_eq!(result.unwrap(), Installed::default());
    let sid = r"S-1-5-21-fake-PC\floor";
    assert_eq!(
        bench.fake.calls,
        [
            "stop".to_owned(),
            format!("admin-only {}", job.dir.display()),
            format!(r"secure {} for PC\floor", data(&job).display()),
            format!("store account {sid}"),
            "logon task".to_owned(),
            format!("check admin-only {}", job.dir.display()),
            "update task".to_owned(),
        ]
    );
    assert_eq!(
        bench.fake.files_when_secured,
        Some(0),
        "admin-only before any file went in"
    );
    assert_eq!(
        bench.fake.update_task,
        Some((job.dir.clone(), sid.to_owned()))
    );

    uninstall(
        &bench.spec,
        &job.dir,
        &mut bench.fake,
        &mut Output::stdout(),
        &mut |_, _| {},
    )
    .unwrap();
    assert!(bench.fake.calls.contains(&"remove update task".to_owned()));
    assert_eq!(bench.fake.update_task, None);

    let mut without = self::bench(&FILES);
    let job = self::job(&without);
    run(&mut without, &job).0.unwrap();
    uninstall(
        &without.spec,
        &job.dir,
        &mut without.fake,
        &mut Output::stdout(),
        &mut |_, _| {},
    )
    .unwrap();
    assert!(!without
        .fake
        .calls
        .iter()
        .any(|c| c.contains("update task") || c.contains("admin-only")));
}

/// The update task runs the uninstaller as SYSTEM: from a folder Setup could not make
/// admin-only, or that fails the check (it, or a folder above it, lets another account change
/// it), it is not registered, a task an earlier install left is removed, and the operator is
/// told why.
#[test]
fn an_install_folder_others_could_change_gets_no_update_task() {
    let refused = |bench: &mut Bench| {
        let job = job(bench);
        let (result, lines) = run(bench, &job);
        assert!(result.unwrap().needs_attention);
        assert!(
            job.dir.join("sample-app.exe").exists(),
            "installed all the same"
        );
        let calls = &bench.fake.calls;
        assert!(
            calls.contains(&"remove update task".to_owned()),
            "{calls:?}"
        );
        assert!(!calls.contains(&"update task".to_owned()), "{calls:?}");
        lines
            .into_iter()
            .find(|line| line.starts_with("ERROR: The update Scheduled Task was not registered"))
            .expect("the operator is told")
    };
    let mut bench = with_updates();
    bench.fake.not_admin_only = Some(r"C:\: Authenticated Users may change it".into());
    let told = refused(&mut bench);
    assert!(
        told.contains(r"C:\: Authenticated Users may change it"),
        "{told}"
    );

    let mut bench = with_updates();
    bench.fake.secure_install_fails = true;
    let told = refused(&mut bench);
    assert!(told.contains("held open by another program"), "{told}");
    assert!(
        !bench
            .fake
            .calls
            .iter()
            .any(|c| c.starts_with("check admin-only")),
        "not checked once securing failed"
    );

    // A spec that also opens the folder to every user is refused before anything is checked.
    let mut bench = with_updates();
    bench.spec.extras.writable_dirs = &["logs"];
    let told = refused(&mut bench);
    assert!(told.contains("cannot both be on"), "{told}");
}

/// An update task that could not be registered leaves the program installed, needing attention
/// (the operator is told, by `update_task::register`).
#[test]
fn an_update_task_that_fails_needs_attention() {
    let mut bench = with_updates();
    bench.fake.update_task_fails = true;
    let job = job(&bench);
    assert!(run(&mut bench, &job).0.unwrap().needs_attention);
    assert!(job.dir.join("sample-app.exe").exists());

    // No account, no update task: the account step already said why.
    let mut bench = with_updates();
    let mut job = self::job(&bench);
    job.console_user = None;
    assert!(run(&mut bench, &job).0.unwrap().needs_attention);
    assert_eq!(bench.fake.update_task, None);
}

/// The sample as a product without a data folder, its step recording what it was given.
fn without_data_folder() -> (Bench, std::sync::Arc<std::sync::Mutex<Vec<String>>>) {
    let mut bench = bench(&FILES);
    bench.spec.data_dir = None;
    let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let heard = std::sync::Arc::clone(&seen);
    bench.spec.post_install = Box::new(move |step, _out| {
        heard.lock().unwrap().push(format!(
            "{} {} data={:?} config={:?} choice={:?}",
            step.app_dir.display(),
            step.version,
            step.data_dir,
            step.switches.get("CONFIG"),
            step.choices.and_then(|c| c.get::<&str>()),
        ));
        true
    });
    (bench, seen)
}

/// Without a data folder, the account is still recorded (by SID) for the next upgrade and the
/// logon task, and the product's step gets the install dir, its switches and the pages' choices.
#[test]
fn a_product_without_a_data_folder_records_its_account_and_runs_its_step() {
    let (mut bench, seen) = without_data_folder();
    let mut job = job(&bench);
    job.data_dir = None;
    job.switches = Switches::default().with("CONFIG", r"C:\x\config.toml");
    job.choices = Some(Choices::new("reconfigure"));
    let (result, _) = run(&mut bench, &job);
    assert_eq!(result.unwrap(), Installed::default());
    assert_eq!(
        bench.fake.calls,
        [
            "stop".to_owned(),
            r"store account S-1-5-21-fake-PC\floor".to_owned(),
            "logon task".to_owned(),
        ],
        "no data folder secured"
    );
    assert_eq!(
        bench.fake.task,
        Some((job.dir.clone(), r"S-1-5-21-fake-PC\floor".to_owned()))
    );
    assert_eq!(
        *seen.lock().unwrap(),
        [format!(
            r#"{} 9.9.9 data=None config=Some("C:\\x\\config.toml") choice=Some("reconfigure")"#,
            job.dir.display()
        )]
    );
}

/// Run as SYSTEM with no one signed in, there is no account to record or start the app for; the
/// product's step still runs (it does not depend on the account), and the install needs
/// attention.
#[test]
fn without_a_data_folder_or_a_desktop_user_the_products_step_still_runs() {
    let (mut bench, seen) = without_data_folder();
    let mut job = job(&bench);
    job.data_dir = None;
    job.console_user = None;
    let (result, lines) = run(&mut bench, &job);
    assert!(result.unwrap().needs_attention);
    assert_eq!(seen.lock().unwrap().len(), 1);
    assert!(bench.fake.task.is_none() && bench.fake.stored_account.is_none());
    assert!(
        lines.iter().any(|l| l.contains("No one is signed in")
            && l.contains("it will not start at logon:")),
        "{lines:?}"
    );
}

/// The folders the app writes in are made, and they and the install dir are opened to every user;
/// another installer's leftovers go.
#[test]
fn writable_folders_are_opened_and_another_installers_leftovers_go() {
    let mut bench = bench(&FILES);
    bench.spec.extras.writable_dirs = &["logs", "crashes/pending"];
    bench.spec.extras.obsolete_files = &["unins000.exe", "unins000.dat"];
    let job = job(&bench);
    std::fs::create_dir_all(&job.dir).unwrap();
    std::fs::write(job.dir.join("unins000.exe"), b"inno").unwrap();
    std::fs::write(job.dir.join("unins000.dat"), b"inno").unwrap();
    let (result, lines) = run(&mut bench, &job);
    result.unwrap();
    assert!(!job.dir.join("unins000.exe").exists() && !job.dir.join("unins000.dat").exists());
    assert!(lines.contains(&"removed unins000.exe, which an earlier installer left".to_owned()));
    let pending = job.dir.join("crashes").join("pending");
    assert!(job.dir.join("logs").is_dir() && pending.is_dir());
    let grants: Vec<&String> = bench
        .fake
        .calls
        .iter()
        .filter(|c| c.starts_with("grant users"))
        .collect();
    assert_eq!(
        grants,
        [
            &format!("grant users {}", job.dir.display()),
            &format!("grant users {}", job.dir.join("logs").display()),
            &format!("grant users {}", pending.display()),
        ]
    );

    // Off, nothing is granted: the install dir stays read-only for users.
    let mut plain = self::bench(&FILES);
    let job = self::job(&plain);
    run(&mut plain, &job).0.unwrap();
    assert!(!plain.fake.calls.iter().any(|c| c.starts_with("grant")));
}

/// The app's shortcuts run it through the console host, with the product's icon; Apps & Features
/// shows the product's icon.
#[test]
fn the_shortcuts_and_the_entry_use_the_products_launcher_and_icons() {
    let mut bench = bench(&FILES);
    bench.spec.extras.launch_through = Some("conhost.exe");
    bench.spec.extras.entry_icon = Some("sample.ico");
    bench.spec.extras.shortcut_icon = Some(Box::new(|dir| Some(dir.join("sample.ico"))));
    let job = job(&bench);
    run(&mut bench, &job).0.unwrap();
    let fake = &bench.fake;
    let conhost = crate::layout::system_dir().join("conhost.exe");
    let app = job.dir.join("sample-app.exe");
    let (link, target) = &fake.shortcuts[0];
    assert!(link.ends_with("Sample App.lnk"));
    assert_eq!(
        target,
        &format!("{} \"{}\"", conhost.display(), app.display())
    );
    assert_eq!(fake.icons[0], job.dir.join("sample.ico"));
    assert_eq!(
        fake.icons[1],
        job.dir.join("uninstall.exe"),
        "the uninstaller's own"
    );
    assert_eq!(fake.icons[2], job.dir.join("sample.ico"), "the desktop's");
    assert_eq!(
        fake.entry.as_ref().unwrap().icon,
        job.dir.join("sample.ico")
    );
}

/// The shortcuts there are now, wherever an install of the sample puts them, and the Start-menu
/// folder when there is one.
fn shortcuts_on_disk(bench: &Bench) -> Vec<String> {
    let root = bench.dir.path();
    let folder = root.join("programs").join("Sample App");
    let mut found: Vec<String> = [root.join("programs"), root.join("desktop"), folder]
        .iter()
        .filter_map(|dir| std::fs::read_dir(dir).ok())
        .flatten()
        .map(|entry| entry.unwrap().path())
        .map(|path| path.strip_prefix(root).unwrap().display().to_string())
        .collect();
    found.sort();
    found
}

/// An app that asks for it is in the Start menu by itself, not in a folder with its uninstaller,
/// and the uninstaller removes both shortcuts and nobody else's.
#[test]
fn an_app_can_be_in_the_start_menu_by_itself() {
    let mut bench = bench(&FILES);
    bench.spec.extras.start_menu_direct = true;
    let job = job(&bench);
    let programs = bench.dir.path().join("programs");
    let other = programs.join("Other.lnk");
    std::fs::create_dir_all(&programs).unwrap();
    std::fs::write(&other, "another app's").unwrap();
    run(&mut bench, &job).0.unwrap();
    assert_eq!(
        shortcuts_on_disk(&bench),
        [
            r"desktop\Sample App.lnk",
            r"programs\Other.lnk",
            r"programs\Sample App.lnk",
        ]
    );
    let app = job.dir.join("sample-app.exe");
    assert_eq!(bench.fake.icons, [app.clone(), app], "the app's own icon");

    // An uninstall.json edited to name another app's shortcut in the same folder.
    let mut record = Record::read(&job.dir).unwrap();
    assert_eq!(record.start_menu, None);
    record.shortcuts.push(other);
    record.write(&job.dir).unwrap();
    uninstall(
        &bench.spec,
        &job.dir,
        &mut bench.fake,
        &mut Output::stdout(),
        &mut |_, _| {},
    )
    .unwrap();
    assert_eq!(shortcuts_on_disk(&bench), [r"programs\Other.lnk"]);
}

/// An upgrade that changes the layout leaves the app in the Start menu once, in either direction,
/// and has Explorer read the icons again.
#[test]
fn an_upgrade_to_the_other_start_menu_layout_removes_the_old_shortcuts() {
    let direct = [r"desktop\Sample App.lnk", r"programs\Sample App.lnk"].as_slice();
    let folder = [
        r"desktop\Sample App.lnk",
        r"programs\Sample App",
        r"programs\Sample App\Sample App.lnk",
        r"programs\Sample App\Uninstall Sample App.lnk",
    ]
    .as_slice();
    for (now_direct, before, after) in [(true, folder, direct), (false, direct, folder)] {
        let mut bench = bench(&FILES);
        let job = job(&bench);
        bench.spec.extras.start_menu_direct = !now_direct;
        run(&mut bench, &job).0.unwrap();
        assert_eq!(shortcuts_on_disk(&bench), before);
        assert!(!bench.fake.calls.contains(&"associations changed".into()));

        bench.spec.extras.start_menu_direct = now_direct;
        run(&mut bench, &job).0.unwrap();
        assert_eq!(shortcuts_on_disk(&bench), after);
        assert!(bench.fake.calls.contains(&"associations changed".into()));
    }
}

/// A shortcut someone else put in the app's old Start-menu folder stays, with the folder.
#[test]
fn leaving_the_start_menu_folder_keeps_what_setup_did_not_put_there() {
    let mut bench = bench(&FILES);
    let job = job(&bench);
    run(&mut bench, &job).0.unwrap();
    let folder = bench.dir.path().join("programs").join("Sample App");
    std::fs::write(folder.join("Notes.lnk"), "mine").unwrap();
    bench.spec.extras.start_menu_direct = true;
    run(&mut bench, &job).0.unwrap();
    let left: Vec<_> = std::fs::read_dir(&folder)
        .unwrap()
        .map(|entry| entry.unwrap().file_name())
        .collect();
    assert_eq!(left, ["Notes.lnk"]);
}

/// A product with a supervisor has its shortcuts start the supervisor, with the app's own icon.
#[test]
fn the_shortcuts_start_the_supervisor_when_there_is_one() {
    let mut bench = bench(&FILES);
    bench.spec.extras.supervisor = Some("sample-watcher.exe");
    let job = job(&bench);
    run(&mut bench, &job).0.unwrap();
    let fake = &bench.fake;
    let (link, target) = &fake.shortcuts[0];
    assert!(link.ends_with("Sample App.lnk"));
    assert_eq!(
        target,
        &format!("{} ", job.dir.join("sample-watcher.exe").display())
    );
    assert_eq!(fake.icons[0], job.dir.join("sample-app.exe"));
}

/// The uninstaller removes what the product says its app leaves, folders and all, and still
/// nothing else.
#[test]
fn the_uninstaller_removes_what_the_app_leaves_too() {
    let mut bench = bench(&FILES);
    bench.spec.extras.uninstall_files = &["settings.toml"];
    bench.spec.extras.uninstall_dirs = &["logs", "crashes"];
    let job = job(&bench);
    run(&mut bench, &job).0.unwrap();
    std::fs::write(job.dir.join("settings.toml"), "name = \"x\"").unwrap();
    std::fs::create_dir_all(job.dir.join("logs")).unwrap();
    std::fs::write(job.dir.join("logs").join("app.log"), "log").unwrap();
    std::fs::create_dir_all(job.dir.join("crashes").join("pending")).unwrap();
    std::fs::write(job.dir.join("crashes").join("pending").join("1.json"), "{}").unwrap();
    uninstall(
        &bench.spec,
        &job.dir,
        &mut bench.fake,
        &mut Output::stdout(),
        &mut |_, _| {},
    )
    .unwrap();
    assert!(!job.dir.exists(), "nothing else was there");

    let mut bench = self::bench(&FILES);
    let job = self::job(&bench);
    run(&mut bench, &job).0.unwrap();
    std::fs::write(job.dir.join("settings.toml"), "kept").unwrap();
    uninstall(
        &bench.spec,
        &job.dir,
        &mut bench.fake,
        &mut Output::stdout(),
        &mut |_, _| {},
    )
    .unwrap();
    assert!(
        job.dir.join("settings.toml").exists(),
        "off, the uninstaller leaves what it did not install"
    );
}
